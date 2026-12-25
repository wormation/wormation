use super::*;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wormation_db::{DEFAULT_TENANT_ID, Uuid, marketplace as jobs};

#[tokio::test]
async fn discovery_policy_precedes_reads() {
    // Isolate operator settings from other tests in this process.
    const FLAG: &str = "WORMATION_PLUGIN_DISCOVERY";
    if std::env::var(FLAG).as_deref() != Ok("false") {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "marketplace::github_tests::discovery_policy_precedes_reads",
            ])
            .env(FLAG, "false")
            .output()
            .unwrap();
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && report.contains("1 passed"),
            "{report}"
        );
        return;
    }
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost")
        .unwrap();
    pool.close().await;
    let t = DEFAULT_TENANT_ID;
    assert!(!browse::enabled());
    assert!(!browse::current_release(&pool, t, 0).await.unwrap());
    assert!(
        browse::browse(&pool, t, "", 0, false, "")
            .await
            .unwrap_err()
            .to_string()
            .contains("disabled")
    );
    assert!(
        browse::open(&pool, t, Uuid::nil(), "org/repo".into(), false, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("disabled")
    );
    let auth = Github::new(&pool, false);
    assert!(
        releases("org/repo", 1, false, 0, true, &auth)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("disabled")
    );
}

pub(super) async fn mock(
    reply: impl Fn(usize, &str) -> (&'static str, &'static str, String) + Send + 'static,
) -> (String, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let (status, headers, body) = reply(
                counter.fetch_add(1, SeqCst),
                &String::from_utf8_lossy(&buf[..n]),
            );
            let response = format!(
                "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    (base, calls)
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_and_authenticated_releases(pool: PgPool) {
    use wormation_plugin_host::{installer::Package, tenant::Catalog};
    let bundle = json!({"component":"","manifest":{
        "id":"demo","version":"3.0.0","kinds":[],"credential_provider":true,
        "hosts_from_credentials":true,"credential_types":[{
            "id":"account","label":"Demo","fields":[{"name":"token","label":"Token","secret":true}],
            "auth":{"kind":"bearer","token":"token"}
        }]
    }})
    .to_string();
    let digest = format!("sha256:{}", hex::encode(Sha256::digest(bundle.as_bytes())));
    let version = Arc::new(AtomicUsize::new(1));
    let upstream = version.clone();
    let (base,calls)=mock(move |_,req|{
        let path=req.split_whitespace().nth(1).unwrap();
        let v=upstream.load(SeqCst);
        assert_eq!(req.contains("authorization: Bearer fixture"),v>=3 && path!="/cdn");
        if path=="/cdn"{return ("200 OK","",bundle.clone());}
        assert!(path.starts_with("/repos/"));
        if v==5 {return ("401 Unauthorized","","".into());}
        if v==6 {return ("429 Too Many Requests","Retry-After: 34\r\n",r#"{"message":"secondary rate limit"}"#.into());}
        let release=json!({"id":42,"draft":false,"published_at":"today","prerelease":false,"tag_name":format!("v{v}.0.0"),
            "assets":[{"id":7,"name":format!("demo-{v}.0.0.wormation-plugin"),"size":bundle.len(),"digest":digest,"state":"uploaded"}]});
        let data=if path.ends_with("/releases/assets/7"){
            return ("302 Found","Location: https://release-assets.githubusercontent.com/cdn\r\n",String::new());
        }else if path.ends_with("/releases/42"){release}
        else if path.contains("/releases?"){json!([release])}
        else if path.contains("/git/ref/"){json!({"object":{"type":"commit","sha":"a".repeat(40)}})}
        else {json!({"id":12,"full_name":path.trim_start_matches("/repos/"),"topics":[TOPIC],"archived":false,
            "fork":false,"private":v==4,"visibility":if v==4{"private"}else{"public"}})};
        ("200 OK","",data.to_string())
    }).await;
    let mut job = Github::new(&pool, false);
    job.mock = Some(base);
    // Replay the old uncached listing pattern in two independent quota windows.
    for _ in 0..2 {
        for i in 0..10 {
            releases(&format!("demo/plugin{i}"), 12, false, 0, false, &job)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE github_anonymous_budget SET core='{}'")
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(calls.load(SeqCst), 60);
    for _ in 0..10 {
        github::reserve(&pool, None).await.unwrap().unwrap();
    }
    assert!(github::reserve(&pool, None).await.unwrap().is_err());
    let repo = "demo/plugin0";
    sqlx::query("UPDATE github_topic_cache SET pages=jsonb_build_array(jsonb_build_object(
        'repos','[[12,\"demo/plugin0\",\"\"]]'::jsonb,'validated',floor(extract(epoch FROM now()))::bigint,
        'more',false,'partial',false))").execute(&pool).await.unwrap();
    version.store(2, SeqCst);
    assert_eq!(
        releases(repo, 12, false, 0, true, &job)
            .await
            .unwrap()
            .1
            .stable,
        "1.0.0"
    );
    assert_eq!(calls.load(SeqCst), 60);
    for (name, id, cached) in [
        (repo, 0, false),
        (repo, 12, true),
        (repo, 12, false),
        ("org/unindexed", 0, false),
    ] {
        assert_eq!(
            releases(name, id, false, 0, cached, &job)
                .await
                .unwrap()
                .1
                .stable,
            "2.0.0"
        );
    }
    assert_eq!(calls.load(SeqCst), 69);
    let t = DEFAULT_TENANT_ID;
    sqlx::query("INSERT INTO plugin_versions(tenant_id,package,version,digest,kinds,requested_hosts,component,provenance)
        VALUES ($1,'demo','1.0.0',$2,'{demo.test}','{}','fixture',
            '{\"transport\":\"github\",\"release\":{\"repository\":\"demo/plugin0\",\"repository_id\":12}}')")
        .bind(t).bind([1u8;32].as_slice()).execute(&pool).await.unwrap();
    assert_eq!(
        jobs::topics::installed(&pool, t).await.unwrap()[0].stable,
        "2.0.0"
    );
    let other: Uuid =
        sqlx::query_scalar("INSERT INTO tenants(slug,name) VALUES ('other','Other') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        jobs::topics::installed(&pool, other)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(releases(repo, 13, false, 0, false, &job).await.is_err());
    sqlx::query("UPDATE github_anonymous_budget SET core=jsonb_build_object('until',floor(extract(epoch FROM now())*1000)::bigint+3600000)").execute(&pool).await.unwrap();
    assert!(releases(repo, 0, false, 0, false, &job).await.is_err());
    let actor:Uuid=sqlx::query_scalar("INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'admin@test.invalid','unused') RETURNING id").bind(t).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO memberships(tenant_id,user_id,role) VALUES($1,$2,'admin') ON CONFLICT(tenant_id,user_id) DO UPDATE SET role='admin'").bind(t).bind(actor).execute(&pool).await.unwrap();
    let id:Uuid=sqlx::query_scalar("INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta) VALUES(gen_random_uuid(),$1,'GitHub','githubApi','{}','test','{\"baseUrl\":\"https://api.github.com\"}') RETURNING id").bind(t).fetch_one(&pool).await.unwrap();
    assert_eq!(
        github::bind_releases(&pool, other, actor, Some(id), 0)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        github::bind(&pool, t, actor, Some(id), 0).await.unwrap(),
        Some(1)
    );
    assert_eq!(github::releases(&pool, t).await.unwrap(), (None, 0));
    assert!(browse::browse(&pool, t, "", 0, false, "").await.is_err());
    assert_eq!(
        github::bind_releases(&pool, t, actor, Some(id), 0)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        github::bind_releases(&pool, t, actor, None, 0)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        github::bind(&pool, t, actor, None, 1).await.unwrap(),
        Some(2)
    );
    assert!(matches!(
        wormation_db::credentials::delete(
            &pool,
            wormation_credentials::Address {
                tenant: t,
                credential: id
            },
            true
        )
        .await
        .unwrap(),
        wormation_db::credentials::Delete::Referenced
    ));
    let listing = browse::open(&pool, t, actor, repo.into(), false, Some(1))
        .await
        .unwrap();
    let claim = jobs::claim(&pool).await.unwrap().unwrap();
    assert_eq!(claim.release_revision, Some(1));
    assert_eq!(claim.id, listing);
    let header = reqwest::header::HeaderValue::from_static("Bearer fixture");
    job.auth = Some((t, id, &header));
    version.store(3, SeqCst);
    let (data, _) = releases(repo, 12, false, 0, true, &job).await.unwrap();
    assert_eq!(data.releases[0].tag, "v3.0.0");
    assert_eq!(
        jobs::topics::installed(&pool, t).await.unwrap()[0].stable,
        "2.0.0"
    );
    assert!(
        jobs::finish(&pool, &claim, Some(json!(data)), None, None)
            .await
            .unwrap()
    );
    let selected = &data.releases[0];
    let preview = jobs::enqueue(
        &pool,
        t,
        actor,
        None,
        None,
        claim.release_revision,
        json!(Task::Preview(selected.clone())),
    )
    .await
    .unwrap()
    .unwrap();
    let review = jobs::claim(&pool).await.unwrap().unwrap();
    assert_eq!(review.id, preview);
    job.preview = true;
    let bytes = download(selected, &job).await.unwrap();
    let package = Package::from_bundle(
        &Catalog::default(),
        &bytes,
        &selected.package,
        &selected.tag,
    )
    .await
    .unwrap();
    package.check_protocol(&pool).await.unwrap();
    let result = json!({"release":selected,"package":package.summary(),
        "transport":"github","bundle":hex::encode(Sha256::digest(&bytes))});
    assert!(!result.to_string().contains("Bearer fixture"));
    assert!(
        jobs::finish(&pool, &review, Some(result), Some(&bytes), None)
            .await
            .unwrap()
    );
    assert_eq!(
        jobs::staged(&pool, t, actor, preview)
            .await
            .unwrap()
            .unwrap()
            .1,
        bytes
    );
    let mut changed = data.releases[0].clone();
    changed.commit = "b".repeat(40);
    assert!(download(&changed, &job).await.is_err());
    changed = data.releases[0].clone();
    changed.asset_id += 1;
    assert!(download(&changed, &job).await.is_err());
    version.store(4, SeqCst);
    let before = calls.load(SeqCst);
    assert!(download(&data.releases[0], &job).await.is_err());
    job.preview = false;
    assert!(releases(repo, 0, false, 0, false, &job).await.is_err());
    version.store(5, SeqCst);
    assert!(releases(repo, 0, false, 0, false, &job).await.is_err());
    version.store(6, SeqCst);
    assert!(releases(repo, 0, false, 0, false, &job).await.is_err());
    assert_eq!(calls.load(SeqCst), before + 4);
    assert!(
        github::reserve_core(&pool, Some((t, id)), true)
            .await
            .unwrap()
            .is_err()
    );
    assert!(
        github::reserve(&pool, Some((t, id)))
            .await
            .unwrap()
            .is_err()
    );
    sqlx::query("UPDATE credentials SET sealed_fields='{\"token\":\"rotated\"}' WHERE tenant_id=$1 AND id=$2")
        .bind(t).bind(id).execute(&pool).await.unwrap();
    assert_eq!(github::releases(&pool, t).await.unwrap(), (Some(id), 2));
    assert!(
        jobs::staged(&pool, t, actor, preview)
            .await
            .unwrap()
            .is_none()
    );
    assert!(jobs::job(&pool, t, actor, listing).await.unwrap().is_none());
    let replaced = browse::open(&pool, t, actor, repo.into(), false, Some(2))
        .await
        .unwrap();
    assert_eq!(
        github::bind_releases(&pool, t, actor, None, 2)
            .await
            .unwrap(),
        Some(3)
    );
    assert!(
        jobs::job(&pool, t, actor, replaced)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !jobs::finish(&pool, &claim, Some(json!(data)), None, None)
            .await
            .unwrap()
    );
    assert!(
        browse::open(&pool, t, actor, repo.into(), false, Some(1))
            .await
            .is_err()
    );
    assert!(
        jobs::enqueue(&pool, t, actor, None, None, Some(1), json!({"Preview":{}}))
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn lower_core_allowance_wins_mid_listing(pool: PgPool) {
    let (base, calls) =
        mock(|n, _| {
            match n {
        0 => ("200 OK", "X-RateLimit-Limit: 15\r\nX-RateLimit-Remaining: 10\r\n",
            json!({"id":1,"full_name":"a/b","topics":[TOPIC],"private":false,"visibility":"public",
                "archived":false,"fork":false}).to_string()),
        1 => ("403 Forbidden", "X-RateLimit-Remaining: 0\r\nRetry-After: 80\r\n", "{}".into()),
        _ => panic!("unexpected retry"),
    }
        })
        .await;
    let mut job = Github::new(&pool, false);
    job.mock = Some(base);
    let err = releases("a/b", 0, false, 0, false, &job)
        .await
        .err()
        .unwrap();
    let reserve = err.downcast_ref::<PreviewReserve>().unwrap();
    assert_eq!(reserve.quota.unwrap().remaining, Some(10));
    assert_eq!(calls.load(SeqCst), 1);
    job.preview = true;
    let mut budget = BUDGET;
    let err = metadata("repos/a/b", &mut budget, &job).await.unwrap_err();
    assert_eq!(err.downcast_ref::<discovery::Limit>().unwrap().seconds, 80);
    assert!(metadata("repos/a/b", &mut budget, &job).await.is_err());
    assert_eq!(calls.load(SeqCst), 2);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn parallel_core_reservations(pool: PgPool) {
    let (base, calls) = mock(|_, _| ("200 OK", "", "{}".into())).await;
    let worker = || async {
        let mut job = Github::new(&pool, false);
        job.mock = Some(base.clone());
        for _ in 0..50 {
            let mut budget = BUDGET;
            if let Err(e) = metadata("repos/org/test", &mut budget, &job).await {
                assert!(e.is::<PreviewReserve>());
                break;
            }
        }
    };
    tokio::join!(worker(), worker());
    assert_eq!(calls.load(SeqCst), 50);
    assert!(github::reserve(&pool, None).await.unwrap().is_ok());
    let mut preview = Github::new(&pool, true);
    preview.mock = Some(base);
    let mut budget = BUDGET;
    for _ in 0..10 {
        metadata("repos/org/test", &mut budget, &preview)
            .await
            .unwrap();
    }
    assert!(
        metadata("repos/org/test", &mut budget, &preview)
            .await
            .unwrap_err()
            .is::<discovery::Limit>()
    );
    assert_eq!(calls.load(SeqCst), 60);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn curated_download_matches_the_tested_bundle(pool: PgPool) {
    const TESTED: &str = "tested bundle";
    let sha = |bytes: &str| hex::encode(Sha256::digest(bytes.as_bytes()));
    // 0: tested, 1: replaced with a digest, 2: replaced without one, 3: archived.
    let state = Arc::new(AtomicUsize::new(0));
    let upstream = state.clone();
    let assets = Arc::new(AtomicUsize::new(0));
    let downloads = assets.clone();
    let (base, _) = mock(move |_, req| {
        let path = req.split_whitespace().nth(1).unwrap();
        let mode = upstream.load(SeqCst);
        let bundle = if matches!(mode, 1 | 2) { "other  bundle" } else { TESTED };
        let data = if path.ends_with("/releases/assets/7") {
            downloads.fetch_add(1, SeqCst);
            return ("200 OK", "", bundle.into());
        } else if path.ends_with("/releases/tags/v1.2.0") {
            let digest = (mode != 2)
                .then(|| format!("sha256:{}", hex::encode(Sha256::digest(bundle.as_bytes()))));
            json!({"id":42,"draft":false,"published_at":"today","prerelease":false,"tag_name":"v1.2.0",
                "assets":[{"id":7,"name":"demo-1.2.0.wormation-plugin","size":bundle.len(),
                    "digest":digest,"state":"uploaded"}]})
        } else if path.contains("/git/ref/tags/v1.2.0") {
            json!({"object":{"type":"commit","sha":"a".repeat(40)}})
        } else {
            assert_eq!(path, "/repos/org/demo", "no search and no release listing");
            json!({"id":12,"full_name":"org/demo","topics":[TOPIC],"archived":mode==3,
                "fork":false,"private":false,"visibility":"public"})
        };
        ("200 OK", "", data.to_string())
    })
    .await;
    let mut job = Github::new(&pool, true);
    job.mock = Some(base);
    let get = |package: &'static str, id| {
        let expected = sha(TESTED);
        let job = &job;
        async move { download_tested("org/demo", id, package, "v1.2.0", &expected, job).await }
    };
    let (selected, bytes) = get("demo", 12).await.unwrap();
    assert_eq!(bytes, TESTED.as_bytes());
    assert_eq!((selected.asset_id, selected.commit), (7, "a".repeat(40)));
    assert!(get("other", 12).await.is_err());
    assert!(get("demo", 13).await.is_err());
    assert_eq!(assets.load(SeqCst), 1);
    state.store(1, SeqCst);
    assert!(get("demo", 12).await.unwrap_err().is::<Untested>());
    assert_eq!(assets.load(SeqCst), 1, "a known mismatch is not downloaded");
    state.store(2, SeqCst);
    assert!(get("demo", 12).await.unwrap_err().is::<Untested>());
    state.store(3, SeqCst);
    let archived = get("demo", 12).await.unwrap_err();
    assert!(!archived.is::<Untested>());
}
