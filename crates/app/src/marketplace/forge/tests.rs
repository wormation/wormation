use super::*;
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use wormation_credentials::SecretFields;
use wormation_db::Uuid;

fn instance(provider: &str, base_url: String) -> Instance {
    Instance {
        id: Uuid::new_v4(),
        provider: provider.into(),
        base_url,
        name: "example".into(),
        credential_id: Some(Uuid::new_v4()),
        enabled: true,
        revision: 1,
    }
}

#[test]
fn tokens_are_bound_to_root_and_provider() {
    let url = root("https://Git.Example:443/tools/").unwrap();
    assert_eq!(url, "https://git.example/tools");
    for bad in [
        "http://git.example",
        "https://u@git.example",
        "https://git.example/a/../b",
        "https://git.example/%2f",
        "https://git.example?q=a",
    ] {
        assert!(root(bad).is_none());
    }
    assert!(!valid_root("forgejo", "https://github.com", true));
    assert!(!valid_root("github", "https://example.org", true));
    assert!(valid_root("github", "https://api.github.com", true));
    let c = Resolved {
        kind: "forgejoApi".into(),
        public: [("baseUrl".into(), url.clone())].into(),
        secrets: SecretFields::from_strings([("token".into(), "private".into())].into()),
    };
    assert!(authorization(&instance("gitlab", url.clone()), &c).is_err());
    assert!(authorization(&instance("forgejo", format!("{url}/other")), &c).is_err());
    let (_, value) = authorization(&instance("forgejo", url), &c).unwrap();
    assert!(value.is_sensitive());
    assert_eq!(value, "token private");
}

#[test]
fn reject_external_or_ambiguous_gitlab_assets() {
    let s = instance("gitlab", "https://git.example".into());
    let mut r = json!({"released_at":"2024-01-01T00:00:00Z","tag_name":"v1.0.0","commit":{"id":"a".repeat(40)},
        "assets":{"links":[{"id":1,"name":"abc-1.0.0.wormation-plugin","url":"https://git.example/api/v4/projects/42/packages/generic/abc/1/abc-1.0.0.wormation-plugin"}]}});
    let parse = |r: &Value| release(&s, "acme/abc", 42, r);
    assert!(parse(&r).is_some());
    let link = r["assets"]["links"][0].clone();
    r["assets"]["links"][0]["url"] = json!(
        "https://git.example/api/v4/projects/acme%2Fabc/packages/generic/abc/1/abc-1%2E0%2E0%2Ewormation-plugin"
    );
    assert_eq!(
        parse(&r).unwrap().asset_path.as_deref(),
        Some("/api/v4/projects/42/packages/generic/abc/1/abc-1.0.0.wormation-plugin")
    );
    for path in [
        "https://git.example.evil",
        "https://git.example/api/v4/projects/43/packages/generic/abc/1",
        "https://git.example/api/v4/projects/42/packages/generic/../1",
    ] {
        r["assets"]["links"][0]["url"] = json!(format!("{path}/abc-1.0.0.wormation-plugin"));
        assert!(parse(&r).is_none());
    }
    r["assets"]["links"] = json!([link, link]);
    assert!(parse(&r).is_none());
}

#[tokio::test]
async fn pagination_and_download_failures_are_bounded() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let s = instance(
        "gitlab",
        format!("http://{}", listener.local_addr().unwrap()),
    );
    let server = tokio::spawn(async move {
        for reply in [
            "200 OK\r\nX-Next-Page: 2\r\nContent-Length: 2\r\n\r\n[]",
            "429 Too Many Requests\r\nRetry-After: 42\r\nContent-Length: 0\r\n\r\n",
            "302 Found\r\nLocation: https://elsewhere.invalid/\r\nContent-Length: 0\r\n\r\n",
            "200 OK\r\nContent-Length: 34603009\r\n\r\n",
            "200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n3\r\ndef\r\n0\r\n\r\n",
        ] {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            loop {
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let reply = reply.replacen("\r\n", "\r\nConnection: close\r\n", 1);
            stream
                .write_all(format!("HTTP/1.1 {reply}").as_bytes())
                .await
                .unwrap();
        }
    });
    let mut forge = Forge {
        instance: &s,
        http: Some(
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
        ),
        authenticated: false,
        budget: BUDGET,
        auth: None,
    };
    assert!(forge.search_projects("", 0).await.unwrap().more);
    for (limit, error) in [
        (BUNDLE, "Forge rate limit. Retry in 42 seconds."),
        (BUNDLE, "forge redirect"),
        (BUNDLE, "Transfer exceeds allowed size"),
        (5, "Transfer exceeds allowed size"),
    ] {
        assert_eq!(
            forge.get("/asset", limit).await.unwrap_err().to_string(),
            error
        );
    }
    server.await.unwrap();
}

#[tokio::test]
async fn browse_lists_topic_pages_with_provider_specific_queries() {
    for provider in ["forgejo", "gitlab"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let s = instance(
            provider,
            format!("http://{}/tools", listener.local_addr().unwrap()),
        );
        let gl = provider == "gitlab";
        let name = if gl { "org/sub/example" } else { "org/example" };
        let path = if gl {
            "/tools/api/v4/projects?topic=wormation-plugin&order_by=id&sort=asc&per_page=100&page="
        } else {
            "/tools/api/v1/repos/search?topic=true&q=wormation-plugin&sort=id&order=asc&limit=50&page="
        };
        let row = |id: u64, name: &str, private: bool, topic: &str| {
            json!({"id":id,"full_name":name,"path_with_namespace":name,"topics":[topic],
                "archived":false,"fork":false,"private":private,
                "visibility":if private {"private"} else {"public"},"description":"Plugin"})
        };
        let page0 = json!([
            row(1, name, false, TOPIC),
            row(2, "org/private", true, TOPIC),
            row(3, "org/other", false, "other"),
        ]);
        let page1 = json!([row(
            4,
            if gl { "org/sub/four" } else { "org/four" },
            false,
            TOPIC
        )]);
        let body = move |rows: &Value| {
            if gl {
                rows.to_string()
            } else {
                json!({"data":rows}).to_string()
            }
        };
        let bodies = [
            (format!("{path}1"), page0.to_string(), true),
            (format!("{path}2"), page1.to_string(), false),
            (format!("{path}1"), page0.to_string(), true),
            (format!("{path}10"), page1.to_string(), true),
        ];
        let server = tokio::spawn(async move {
            for (index, (path, _, next)) in bodies.into_iter().enumerate() {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
                loop {
                    line.clear();
                    stream.read_line(&mut line).await.unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let rows = if index == 1 || index == 3 {
                    body(&page1)
                } else {
                    body(&page0)
                };
                let more = if !next {
                    String::new()
                } else if gl {
                    format!("X-Next-Page: {}\r\n", index + 2)
                } else {
                    "Link: <next>; rel=\"next\"\r\n".into()
                };
                stream
                    .write_all(format!("HTTP/1.1 200 OK\r\n{more}Connection: close\r\nContent-Length: {}\r\n\r\n{rows}", rows.len()).as_bytes())
                    .await
                    .unwrap();
            }
        });
        let http = Client::builder().no_proxy().build().unwrap();
        let mut forge = Forge {
            instance: &s,
            http: Some(http.clone()),
            authenticated: false,
            budget: BUDGET,
            auth: None,
        };
        let first = forge.browse_projects(0).await.unwrap();
        assert_eq!(first.repos.iter().map(|r| r.0).collect::<Vec<_>>(), [1]);
        assert!(first.more && !first.truncated);
        let second = forge.browse_projects(1).await.unwrap();
        assert_eq!(second.repos.iter().map(|r| r.0).collect::<Vec<_>>(), [4]);
        assert!(!second.more && !second.truncated);
        let mut authenticated = Forge {
            instance: &s,
            http: Some(http),
            authenticated: true,
            budget: BUDGET,
            auth: None,
        };
        let visible = authenticated.browse_projects(0).await.unwrap();
        assert_eq!(
            visible.repos.iter().map(|r| r.0).collect::<Vec<_>>(),
            [1, 2]
        );
        let last = authenticated.browse_projects(9).await.unwrap();
        assert_eq!(last.repos.iter().map(|r| r.0).collect::<Vec<_>>(), [4]);
        assert!(last.partial && last.truncated && !last.more);
        server.await.unwrap();
    }
}

// Inject a loopback client only in tests. Production always constructs a pinned HTTPS client.
#[tokio::test]
async fn discovery_through_asset_recheck_on_both_forges() {
    for provider in ["forgejo", "gitlab"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let s = instance(
            provider,
            format!("http://{}/tools", listener.local_addr().unwrap()),
        );
        let gl = provider == "gitlab";
        let name = if gl { "org/sub/example" } else { "org/example" };
        let repo = if gl {
            "/api/v4/projects/42"
        } else {
            "/api/v1/repos/org/example"
        };
        let search = if gl {
            "/api/v4/projects?topic=wormation-plugin&search=example&per_page=20&page=1"
        } else {
            "/api/v1/repos/search?topic=true&q=wormation-plugin&limit=20&page=1"
        };
        let project = json!({"id":42,"topics":[TOPIC],"archived":false,"fork":false,"private":true,"visibility":"private","full_name":name,"path_with_namespace":name});
        assert!(eligible(&project, gl, false).is_none());
        let mut unrelated = project.clone();
        unrelated["topics"] = json!(["wormation-plugin-other"]);
        let rows = json!([project, unrelated]);
        let results = if gl { rows } else { json!({"data":rows}) };
        let asset = if gl {
            "/api/v4/projects/42/packages/generic/demo/1/demo-1.0.0.wormation-plugin"
        } else {
            "/org/example/releases/download/v1.0.0/demo-1.0.0.wormation-plugin"
        };
        let url = format!("{}{asset}", s.base_url);
        let a = json!({"name":"demo-1.0.0.wormation-plugin","size":6,"id":2,"url":url,"browser_download_url":url});
        let sha = "a".repeat(40);
        let tag = json!({"name":"v1.0.0","commit":{"sha":sha,"id":sha}});
        let date = "2024-01-01T00:00:00Z";
        let r = json!({"tag_name":"v1.0.0","draft":false,"id":1,"published_at":date,"released_at":date,
            "commit":{"id":sha},"assets":if gl{json!({"links":[a]})}else{json!([a])}});
        let tags = format!(
            "{repo}/{}/v1.0.0",
            if gl { "repository/tags" } else { "tags" }
        );
        let release = format!("{repo}/releases/{}", if gl { "v1.0.0" } else { "1" });
        let list = format!(
            "{repo}/releases?{}=100&page=1",
            if gl { "per_page" } else { "limit" }
        );
        let server = tokio::spawn(async move {
            for (path, body) in [
                (search, results.to_string()),
                (repo, project.to_string()),
                (&list, json!([r]).to_string()),
                (&tags, tag.to_string()),
                (repo, project.to_string()),
                (&release, r.to_string()),
                (&tags, tag.to_string()),
                (asset, "bundle".into()),
                (repo, project.to_string()),
                (&release, r.to_string()),
                (&tags, tag.to_string().replace(&sha, &"b".repeat(40))),
            ] {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                assert_eq!(line, format!("GET /tools{path} HTTP/1.1\r\n"));
                let mut authenticated = false;
                loop {
                    line.clear();
                    stream.read_line(&mut line).await.unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    authenticated |= line.trim()
                        == if gl {
                            "private-token: lab"
                        } else {
                            "authorization: token jo"
                        };
                }
                assert!(authenticated);
                stream.write_all(format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
        });
        let c = Resolved {
            kind: format!("{provider}Api"),
            public: [("baseUrl".into(), "https://example.org".into())].into(),
            secrets: SecretFields::from_strings(
                [("token".into(), if gl { "lab" } else { "jo" }.into())].into(),
            ),
        };
        let auth = authorization(&instance(provider, "https://example.org".into()), &c).unwrap();
        let mut forge = Forge {
            instance: &s,
            http: Some(Client::builder().no_proxy().build().unwrap()),
            authenticated: true,
            budget: BUDGET,
            auth: Some(auth),
        };
        let search = forge.search_projects("example", 0).await.unwrap();
        assert_eq!(search.repos, vec![(42, name.into(), String::new())]);
        let listing = forge.releases(name, 42, false, 0).await.unwrap();
        let selected = &listing.releases[0];
        assert_eq!(forge.download(selected).await.unwrap(), b"bundle");
        assert!(forge.download(selected).await.is_err());
        server.await.unwrap();
    }
}
