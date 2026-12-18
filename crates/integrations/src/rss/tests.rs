use axum::{
    Router,
    http::{StatusCode, header},
    response::Redirect,
    routing::get,
};
use tokio::{net::TcpListener, task::JoinHandle};
use wormation_credentials::NoCredentials;
use wormation_nodes::RunInfo;

use super::*;

const RSS: &str = r#"<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/">
  <channel><title>Channel metadata</title><link>https://example.com/</link><description>News</description>
    <item><guid>lead</guid><title>Lead</title><description>Short &amp; sweet</description>
      <content:encoded><![CDATA[<p>Full story</p>]]></content:encoded>
      <pubDate>Wed, 9 Dec 2026 10:00:00 +0100</pubDate><category>News</category>
      <link>lead.html</link><enclosure url="https://example.com/lead.mp3" length="12" type="audio/mpeg"/>
    </item>
    <item><guid>second</guid><title>Second</title></item>
  </channel>
</rss>"#;

const ATOM: &str = r#"<feed xmlns="http://www.w3.org/2005/Atom" xml:base="./stories/">
  <id>urn:example:feed</id><title>Example</title><updated>2026-12-09T10:00:00Z</updated>
  <entry><id>urn:example:entry</id><title>Story</title><link href="story.html"/>
    <content src="body.html" type="text/html"/><updated>2026-12-09T10:00:00Z</updated>
    <author><name>Example Writer</name></author>
  </entry>
</feed>"#;

const EMPTY: &str = r#"<rss version="2.0"><channel><title>Empty</title>
  <link>https://example.com/</link><description>No entries</description></channel></rss>"#;

fn items(feed: &str) -> Vec<Value> {
    let base = Url::parse("https://example.com/news/feed.xml").unwrap();
    parse_feed(feed.as_bytes(), Some(&base))
        .unwrap()
        .into_iter()
        .map(entry_data)
        .collect()
}

#[test]
fn rss_versions_normalize_entry_data() {
    for version in ["0.91", "0.92"] {
        let feed = format!(
            r#"<rss version="{version}"><channel><title>Channel</title><link>https://example.com/</link>
            <description>News</description><language>en</language>
            <item><title>Legacy</title><link>https://example.com/legacy</link></item>
            </channel></rss>"#
        );
        assert_eq!(items(&feed)[0]["title"], "Legacy", "RSS {version}");
    }
    let rdf = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns="http://purl.org/rss/1.0/">
      <channel rdf:about="https://example.com/"><title>Channel</title><link>https://example.com/</link>
        <description>News</description><items><rdf:Seq><rdf:li rdf:resource="https://example.com/rdf"/></rdf:Seq></items>
      </channel>
      <item rdf:about="https://example.com/rdf"><title>RDF story</title><link>https://example.com/rdf</link></item>
    </rdf:RDF>"#;
    assert_eq!(items(rdf)[0]["title"], "RDF story");
    assert_eq!(
        items(RSS),
        vec![
            json!({
                "id": "lead", "title": "Lead", "summary": "Short & sweet",
                "content": "<p>Full story</p>", "contentType": "text/html", "contentUrl": null,
                "published": "2026-12-09T09:00:00Z", "updated": "2026-12-09T09:00:00Z",
                "links": ["https://example.com/news/lead.html", "https://example.com/lead.mp3"],
                "authors": [], "categories": ["News"],
            }),
            json!({
                "id": "second", "title": "Second", "summary": null, "content": null,
                "contentType": null, "contentUrl": null, "published": null, "updated": null,
                "links": [], "authors": [], "categories": [],
            }),
        ]
    );
}

#[test]
fn atom_and_json_feed_normalize_entry_data() {
    let atom = &items(ATOM)[0];
    assert_eq!(
        atom["links"],
        json!(["https://example.com/news/stories/story.html"])
    );
    assert_eq!(atom["contentUrl"], "body.html");
    assert_eq!(atom["content"], Value::Null);
    assert_eq!(atom["authors"], json!(["Example Writer"]));
    assert_eq!(atom["updated"], "2026-12-09T10:00:00Z");

    for version in ["1", "1.1"] {
        let feed = json!({
            "version": format!("https://jsonfeed.org/version/{version}"),
            "title": "Channel",
            "items": [
                {"id": "html", "content_html": "<b>Rich</b>", "content_text": "Rich", "tags": ["Tag"],
                 "attachments": [{"url":"https://example.com/a.mp3", "mime_type":"audio/mpeg"}]},
                {"id": "text", "content_text": "Just text"},
            ],
        });
        let entries = items(&feed.to_string());
        assert_eq!(entries[0]["id"], "html", "JSON Feed {version}");
        assert_eq!(entries[0]["content"], "<b>Rich</b>");
        assert_eq!(entries[0]["contentType"], "text/html");
        assert_eq!(entries[0]["summary"], "Rich");
        assert_eq!(entries[0]["links"], json!(["https://example.com/a.mp3"]));
        assert_eq!(entries[0]["categories"], json!(["Tag"]));
        assert_eq!(entries[1]["content"], "Just text");
        assert_eq!(entries[1]["contentType"], "text/plain");
    }
}

#[test]
fn empty_feeds_are_valid_but_invalid_bodies_are_errors() {
    assert!(items(EMPTY).is_empty());
    let base = Url::parse("https://example.com/feed.xml").unwrap();
    for body in [
        "",
        "<html>Not a feed</html>",
        "trailing log output<rss version=\"2.0\"><channel/></rss>",
        "<rss version=\"2.0\"><channel><item>",
        "<rss version=\"2.0\"><channel><title>Incomplete</title></channel>",
        "<rss version=\"2.0\"><channel/></rss><extra/>",
        r#"{"version":"https://jsonfeed.org/version/2","title":"Unsupported","items":[]}"#,
        r#"{"version":"https://jsonfeed.org/version/1.1","title":"Broken","items":["#,
    ] {
        assert!(parse_feed(body.as_bytes(), Some(&base)).is_err(), "{body}");
    }
}

fn generated_feed(count: usize, content: &str) -> String {
    EMPTY.replace(
        "</channel>",
        &format!(
            "{}</channel>",
            format!("<item><guid>test</guid><description>{content}</description></item>")
                .repeat(count)
        ),
    )
}

async fn serve(routes: Router) -> (Url, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    (url, server)
}

#[tokio::test]
async fn follows_redirects_and_uses_the_final_url_as_the_base() {
    let (base, server) = serve(
        Router::new()
            .route(
                "/redirect",
                get(|| async { Redirect::temporary("/feeds/atom") }),
            )
            .route(
                "/feeds/atom",
                get(|| async { ([(header::CONTENT_TYPE, "application/octet-stream")], ATOM) }),
            )
            .route("/loop", get(|| async { Redirect::temporary("/loop") }))
            .route(
                "/not-found",
                get(|| async { (StatusCode::NOT_FOUND, "private response") }),
            ),
    )
    .await;
    let client = RssClient::with_policy(HttpOptions::default());
    let url = base.join("redirect").unwrap();
    let entry = client
        .read(url.as_str(), ReadMode::Action)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(
        entry_data(entry)["links"],
        json!([base.join("feeds/stories/story.html").unwrap().as_str()])
    );
    assert!(
        client
            .read(url.as_str(), ReadMode::Trigger)
            .await
            .unwrap_err()
            .to_string()
            .contains("redirect")
    );
    let url = base.join("loop").unwrap();
    assert!(
        client
            .read(url.as_str(), ReadMode::Action)
            .await
            .unwrap_err()
            .to_string()
            .contains("five redirects")
    );
    let error = client
        .read(
            base.join("not-found?token=private").unwrap().as_str(),
            ReadMode::Action,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("404"));
    assert!(!error.contains("private"));
    server.abort();
}

#[tokio::test]
async fn checks_destination_policy_before_the_initial_request_and_after_redirects() {
    let (base, server) = serve(Router::new().route(
        "/redirect",
        get(|| async { Redirect::temporary("http://127.0.0.1:1/feed") }),
    ))
    .await;
    let mut client = RssClient::new();
    for url in [
        "ftp://example.com/feed",
        "http://secret@example.com/feed",
        "http://127.0.0.1/feed",
    ] {
        let error = client
            .read(url, ReadMode::Action)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("network policy") || error.contains("without user info"));
        assert!(!error.contains("secret"));
    }
    // Let just the first destination reach the fixture. The second must be rejected
    // by the same production URL policy before any HTTP request is sent.
    client.client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve("feed.example.test", base.socket_addrs(|| None).unwrap()[0])
        .build()
        .unwrap();
    let mut url = base.join("redirect").unwrap();
    url.set_host(Some("feed.example.test")).unwrap();
    assert!(
        client
            .read(url.as_str(), ReadMode::Action)
            .await
            .unwrap_err()
            .to_string()
            .contains("network policy")
    );
    server.abort();
}

#[tokio::test]
async fn limits_body_size_entry_count_and_download_time() {
    let (base, server) = serve(
        Router::new()
            .route("/large", get(|| async { " ".repeat(MAX_FEED_BYTES + 1) }))
            .route(
                "/many",
                get(|| async { generated_feed(MAX_FEED_ENTRIES + 1, "x") }),
            )
            .route(
                "/wait",
                get(|| async { std::future::pending::<&str>().await }),
            ),
    )
    .await;
    let mut client = RssClient::with_policy(HttpOptions::default());
    for (path, message) in [
        ("large", "exceeds 2 MiB"),
        ("many", "more than 1000 entries"),
    ] {
        let error = client
            .read(base.join(path).unwrap().as_str(), ReadMode::Action)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
    client.timeout = Duration::from_millis(100);
    let error = client
        .read(base.join("wait").unwrap().as_str(), ReadMode::Action)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("timed out"), "{error}");
    server.abort();
}

fn context(config: &Value, inputs: Vec<Value>, collect_item_errors: bool) -> NodeContext<'_> {
    NodeContext {
        node_id: "rss",
        config,
        inputs: PortItems::from([(MAIN.into(), inputs)]),
        run: RunInfo {
            timezone: Default::default(),
            run_id: "run",
            tenant_id: None,
            manual: true,
            input: &Value::Null,
            variables: &Value::Null,
        },
        resumed: false,
        credentials: &NoCredentials,
        collect_item_errors,
        cancellation: Default::default(),
        node_outputs: None,
        lineage: None,
        ai: None,
    }
}

#[tokio::test]
async fn evaluates_each_input_and_reads_entries_again_on_every_run() {
    let (base, server) = serve(
        Router::new()
            .route("/rss", get(|| async { RSS }))
            .route("/atom", get(|| async { ATOM }))
            .route("/empty", get(|| async { EMPTY })),
    )
    .await;
    let node = RssRead(RssClient::with_policy(HttpOptions::default()));
    let config = json!({"url":"{{ $json.feedUrl }}"});
    let rss = json!({"feedUrl": base.join("rss").unwrap().as_str(), "inputField": "not output"});
    let bad = json!({"feedUrl": false});
    let sources = vec![
        rss.clone(),
        bad.clone(),
        json!({"feedUrl": base.join("atom").unwrap().as_str()}),
        json!({"feedUrl": base.join("empty").unwrap().as_str()}),
        rss,
    ];
    for _ in 0..2 {
        let result = node
            .execute(context(&config, sources.clone(), true))
            .await
            .unwrap();
        let NodeResult::OutputWithErrors { output, errors } = result else {
            panic!("expected successful entries and one item error");
        };
        let ids: Vec<_> = output[MAIN]
            .iter()
            .map(|entry| entry["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["lead", "second", "urn:example:entry", "lead", "second"]
        );
        assert!(
            !output[MAIN][0]
                .as_object()
                .unwrap()
                .contains_key("inputField")
        );
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].item, bad);
    }
    assert!(
        node.execute(context(&config, sources, false))
            .await
            .is_err()
    );
    let literal = json!({"url": base.join("empty").unwrap().as_str()});
    let NodeResult::Output(output) = node
        .execute(context(&literal, vec![json!({})], false))
        .await
        .unwrap()
    else {
        panic!("expected empty output");
    };
    assert!(output[MAIN].is_empty());
    assert!(
        node.execute(context(&Value::Null, Vec::new(), false))
            .await
            .is_ok()
    );
    server.abort();
}

#[tokio::test]
async fn rejects_aggregate_output_over_the_count_or_byte_limit() {
    let (base, server) = serve(
        Router::new()
            .route(
                "/count",
                get(|| async { generated_feed(MAX_FEED_ENTRIES, "x") }),
            )
            .route(
                "/bytes",
                get(|| async { generated_feed(1, &"x".repeat(1024 * 1024)) }),
            ),
    )
    .await;
    let node = RssRead(RssClient::with_policy(HttpOptions::default()));
    for (path, count) in [("count", 11), ("bytes", 8)] {
        let config = json!({"url": base.join(path).unwrap().as_str()});
        let result = node
            .execute(context(&config, vec![json!({}); count], true))
            .await;
        assert!(
            matches!(result, Err(NodeError::Execution(message)) if message.contains("10,000 entries or 8 MiB"))
        );
    }
    server.abort();
}
