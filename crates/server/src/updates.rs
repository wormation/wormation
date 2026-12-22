use crate::api::pb::{self, GetUpdateStatusResponse as Status, UpdateCheckState as State};
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::{sync::RwLock, time::Duration};
use url::Url;
use wormation_app::changelog::evaluate_updates;
use wormation_db::{PgPool, update_check};
mod fetch;
use fetch::Snapshot;

pub const DEFAULT_NOTES: &str =
    "https://raw.githubusercontent.com/wormation/wormation/main/CHANGELOG.md";
const DEFAULT_RELEASES: &str =
    "https://api.github.com/repos/wormation/wormation/releases?per_page=100";
const LIMIT: usize = 2 * 1024 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
pub struct Checker {
    url: Url,
    releases: Option<Url>,
    source_key: String,
    client: Client,
}

fn digest(first: &str, second: &str) -> String {
    hex::encode(
        Sha256::new()
            .chain_update(first)
            .chain_update([0])
            .chain_update(second)
            .finalize(),
    )
}

fn source_url(source: &str) -> anyhow::Result<Url> {
    let url = Url::parse(source)?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none(),
        "Update URL must use HTTP(S) without credentials"
    );
    if url.scheme() == "http" {
        tracing::warn!("Update checks use unencrypted HTTP");
    }
    Ok(url)
}

impl Checker {
    pub fn new(
        enabled: bool,
        source: &str,
        releases: Option<&str>,
    ) -> anyhow::Result<Option<Self>> {
        if !enabled {
            return Ok(None);
        }
        let url = source_url(source)?;
        let releases = releases
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (source == DEFAULT_NOTES).then_some(DEFAULT_RELEASES))
            .map(source_url)
            .transpose()?;
        let source_key = digest(
            url.as_str(),
            releases.as_ref().map(Url::as_str).unwrap_or_default(),
        );
        let client = Client::builder()
            .user_agent("wormation-update-check")
            .no_gzip()
            .referer(false)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() <= 3
                    && attempt.previous().first().is_some_and(|first| {
                        first.origin() == attempt.url().origin()
                            && attempt.url().username().is_empty()
                            && attempt.url().password().is_none()
                    })
                {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Some(Self {
            url,
            releases,
            source_key,
            client,
        }))
    }

    pub async fn run(self, pool: PgPool, age: Duration) {
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            if self.check(&pool, age).await.is_err() {
                tracing::warn!("Could not persist update check");
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    }

    pub async fn check(&self, pool: &PgPool, age: Duration) -> wormation_db::Result<()> {
        let Some(releases) = &self.releases else {
            return Ok(());
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(55);
        let Some(claim) =
            update_check::claim_due(pool, &self.source_key, age, Duration::from_secs(60)).await?
        else {
            return Ok(());
        };
        match tokio::time::timeout_at(deadline, self.fetch(releases, claim.snapshot.as_deref()))
            .await
        {
            Ok(Ok(text)) => {
                let sha = digest(&self.source_key, &text);
                claim.record_success(pool, &sha, &text).await
            }
            Ok(Err(failure)) => {
                claim
                    .record_failure(pool, failure.message, failure.retry_at)
                    .await
            }
            Err(_) => {
                claim
                    .record_failure(pool, "Update check timed out", None)
                    .await
            }
        }
    }
}

fn evaluate(text: &str, installed: &str) -> Status {
    let updates = serde_json::from_str::<Snapshot>(text)
        .ok()
        .and_then(|snapshot| {
            evaluate_updates(
                &snapshot.notes.body,
                installed,
                snapshot.pages.iter().flat_map(|p| &p.body),
            )
        });
    let Some(u) = updates else {
        return Status {
            state: State::Error.into(),
            ..Default::default()
        };
    };
    let security = u.security_releases_behind > 0;
    Status {
        state: if security {
            State::SecurityUpdateAvailable
        } else if u.releases_behind > 0 {
            State::UpdateAvailable
        } else {
            State::UpToDate
        }
        .into(),
        releases_behind: u.releases_behind,
        security_releases_behind: u.security_releases_behind,
        has_security_updates: security,
        installed_version_yanked: u.installed_version_yanked,
        latest_version: u.latest_version,
        latest_release_date: u.latest_release_date,
        newer_releases_truncated: u.releases_behind as usize > u.newer_releases.len(),
        newer_releases: u
            .newer_releases
            .into_iter()
            .map(|(r, matches)| pb::UpdateRelease {
                version: r.version.to_string(),
                release_date: r.release_date,
                summary: r.summary,
                compare_url: r.compare_url,
                sections: r
                    .sections
                    .into_iter()
                    .map(|s| pb::ChangelogSection {
                        title: s.title,
                        items: s.items,
                    })
                    .collect(),
                has_security_changes: !matches.is_empty(),
                security_matches: matches
                    .into_iter()
                    .map(|m| pb::SecurityChangeMatch {
                        section_title: m.section_title,
                        item_text: m.item_text,
                        kind: if m.indicator.is_some() {
                            pb::SecurityMatchKind::AdvisoryOrKeyword
                        } else {
                            pb::SecurityMatchKind::SecuritySection
                        }
                        .into(),
                        indicator: m.indicator,
                    })
                    .collect(),
            })
            .collect(),
        ..Default::default()
    }
}

fn cached(sha: String, text: &str) -> Status {
    static SLOT: RwLock<Option<(String, Status)>> = RwLock::new(None);
    if let Some((key, value)) = SLOT.read().unwrap().as_ref()
        && key == &sha
    {
        return value.clone();
    }
    let result = evaluate(text, VERSION);
    *SLOT.write().unwrap() = Some((sha, result.clone()));
    result
}

pub async fn status(pool: &PgPool, checker: Option<&Checker>) -> wormation_db::Result<Status> {
    let mut result = Status::default();
    if let Some(checker) = checker {
        result.set_state(State::Pending);
        if checker.releases.is_none() {
            result.set_state(State::Error);
            result.last_error =
                Some("Set WORMATION_UPDATE_RELEASES_URL for the custom changelog mirror".into());
        } else if let Some(row) = update_check::get(pool, &checker.source_key).await? {
            if let (Some(sha), Some(text)) = (row.snapshot_sha256, row.snapshot) {
                result = cached(sha, &text);
            } else if row.last_error.is_some() {
                result.set_state(State::Error);
            }
            result.checked_at = row.checked_at.map(|t| t.to_rfc3339());
            result.succeeded_at = row.succeeded_at.map(|t| t.to_rfc3339());
            result.last_error = row.last_error;
        }
        let mut url = checker.url.clone();
        url.set_query(None);
        url.set_fragment(None);
        result.source_url = url.into();
    } else {
        result.set_state(State::Disabled);
    }
    result.installed_version = VERSION.into();
    result.build_commit = option_env!("WORMATION_COMPILED_COMMIT").map(str::to_owned);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        http::{HeaderMap, StatusCode, header},
        response::IntoResponse,
        routing::get,
    };
    use std::sync::{Arc, Mutex};

    #[test]
    fn configuration_defaults_and_override() {
        use clap::Parser;
        let config =
            crate::Cli::try_parse_from(["server", "--update-check-interval-secs", "7200"]).unwrap();
        assert_eq!(config.serve.update_check_interval_secs, 7200);
        let checker = Checker::new(true, DEFAULT_NOTES, None).unwrap().unwrap();
        assert_eq!(checker.releases.unwrap().as_str(), DEFAULT_RELEASES);
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn publication_revalidation_and_failure_recovery(pool: PgPool) {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        const COMPARE: &str = "https://github.com/wormation/wormation/compare/v0.57.0...v0.58.0";
        sqlx::query("INSERT INTO installation_update_state (source_url,changelog_sha256,changelog_text,checked_at) VALUES ('old','hash','## 99.0.0',now())")
            .execute(&pool).await.unwrap();
        let stage = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let notes_stage = stage.clone();
        let note_calls = calls.clone();
        let pages = stage.clone();
        let notes = get(move |headers: HeaderMap| async move {
            note_calls.fetch_add(1, SeqCst);
            let i = notes_stage.load(SeqCst);
            if headers.contains_key(header::IF_NONE_MATCH) && !matches!(i, 2 | 9) {
                return StatusCode::NOT_MODIFIED.into_response();
            }
            let title = if i == 2 { "Fixed" } else { "Security" };
            let text =
                format!("## 0.58.0\n### {title}\n- corrected\n## 0.57.0\n[0.58.0]: {COMPARE}");
            ([(header::ETAG, format!("\"notes{i}\""))], text).into_response()
        });
        let first = get(|headers: HeaderMap| async move {
            if headers.contains_key(header::IF_NONE_MATCH) {
                return StatusCode::NOT_MODIFIED.into_response();
            }
            let links = [
                (header::LINK, "</next>; rel=\"next\""),
                (header::ETAG, "\"first\""),
            ];
            let body = r#"[{"tag_name":"v0.57.0","draft":false,"prerelease":false,"published_at":"2026-12-21T00:00:00Z"}]"#;
            (links, body).into_response()
        });
        let second = get(move |headers: HeaderMap| async move {
            let i = pages.load(SeqCst);
            match i {
                2 => {
                    assert_eq!(headers[header::IF_NONE_MATCH], "\"page1\"");
                    return StatusCode::NOT_MODIFIED.into_response();
                }
                3 => return StatusCode::BAD_GATEWAY.into_response(),
                4 | 5 => {
                    let code = if i == 4 {
                        StatusCode::FORBIDDEN
                    } else {
                        StatusCode::TOO_MANY_REQUESTS
                    };
                    return (code, [(header::RETRY_AFTER, "180")], "private").into_response();
                }
                6 => return "[]".into_response(),
                7 => {
                    return (
                        [(header::LINK, "<https://example.org/>; rel=\"next\"")],
                        "[]",
                    )
                        .into_response();
                }
                8 => tokio::time::sleep(Duration::from_secs(12)).await,
                _ => {}
            }
            let body = axum::Json(serde_json::json!([
                {"tag_name":"v0.57.0","draft":false,"prerelease":false,"published_at":"2026-12-21T00:00:00Z"},
                {"tag_name":"v0.58.0","draft":i==0,"prerelease":false,"published_at":"2026-12-22T00:00:00Z"}
            ]));
            ([(header::ETAG, format!("\"page{i}\""))], body).into_response()
        });
        let app = Router::new()
            .route("/notes", notes)
            .route("/list", first)
            .route("/next", second);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let checker = Checker::new(
            true,
            &format!("{base}/notes"),
            Some(&format!("{base}/list")),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            status(&pool, Some(&checker)).await.unwrap().state(),
            State::Pending
        );
        let age = Duration::from_secs(3600);
        let replica = checker.clone();
        tokio::try_join!(
            checker.check(&pool, age),
            replica.check(&pool, Duration::from_secs(30))
        )
        .unwrap();
        assert_eq!(calls.load(SeqCst), 1);
        for i in 0..=9 {
            stage.store(i, SeqCst);
            if i > 0 {
                checker.check(&pool, Duration::ZERO).await.unwrap();
            }
            let result = status(&pool, Some(&checker)).await.unwrap();
            assert_eq!(
                result.last_error.is_some(),
                (3..=8).contains(&i),
                "stage {i}"
            );
            let row = update_check::get(&pool, &checker.source_key)
                .await
                .unwrap()
                .unwrap();
            let snapshot = row.snapshot.unwrap();
            let previous = evaluate(&snapshot, "0.57.0");
            let older = evaluate(&snapshot, "0.56.0");
            assert_eq!(older.releases_behind, previous.releases_behind + 1);
            assert_eq!(previous.releases_behind, u32::from(i > 0));
            assert_eq!(previous.has_security_updates, i == 1 || i == 9);
            if i > 0 {
                assert_eq!(
                    previous.newer_releases[0].compare_url.as_deref(),
                    Some(COMPARE)
                );
            }
            if matches!(i, 4 | 5) {
                let before = calls.load(SeqCst);
                replica.check(&pool, Duration::ZERO).await.unwrap();
                assert_eq!(calls.load(SeqCst), before);
                sqlx::query("UPDATE installation_verified_updates SET retry_at=now()")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        }
        let other = Checker::new(
            true,
            &format!("{base}/notes"),
            Some(&format!("{base}/missing")),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            status(&pool, Some(&other)).await.unwrap().state(),
            State::Pending
        );
        other.check(&pool, age).await.unwrap();
        assert_eq!(
            status(&pool, Some(&other)).await.unwrap().state(),
            State::Error
        );
        task.abort();
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn private_conditional_fetch_and_stale_status(pool: PgPool) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let app = Router::new().route(
            "/",
            get(move |headers: HeaderMap| async move {
                let mut list = seen.lock().unwrap();
                list.push(headers);
                match list.len() {
                    1 => (
                        [
                            (header::ETAG, "\"one\""),
                            (header::LAST_MODIFIED, "Tue, 01 Dec 2026 10:00:00 GMT"),
                        ],
                        "## 99.0.0\n### Security\n- fixed",
                    )
                        .into_response(),
                    2 => StatusCode::NOT_MODIFIED.into_response(),
                    3 => "x".repeat(LIMIT + 1).into_response(),
                    4 => "## [Unreleased]".into_response(),
                    _ => "".into_response(),
                }
            }),
        );
        let app = app.route("/releases",get(||async { r#"[{"tag_name":"v99.0.0","draft":false,"prerelease":false,"published_at":"2026-12-22T00:00:00Z"}]"# }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let releases = format!("http://{}/releases", listener.local_addr().unwrap());
        let url = format!(
            "http://{}/?secret=yes#private",
            listener.local_addr().unwrap()
        );
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let disabled = Checker::new(false, &url, Some(&releases)).unwrap();
        assert_eq!(
            status(&pool, disabled.as_ref()).await.unwrap().state(),
            State::Disabled
        );
        assert!(requests.lock().unwrap().is_empty());
        let misconfigured = Checker::new(true, &url, None).unwrap().unwrap();
        misconfigured.check(&pool, Duration::ZERO).await.unwrap();
        assert_eq!(
            status(&pool, Some(&misconfigured)).await.unwrap().state(),
            State::Error
        );
        assert!(requests.lock().unwrap().is_empty());
        let checker = Checker::new(true, &url, Some(&releases)).unwrap().unwrap();
        assert_eq!(
            status(&pool, Some(&checker)).await.unwrap().state(),
            State::Pending
        );
        for error in [
            None,
            None,
            Some("2 MiB"),
            Some("No valid"),
            Some("No valid"),
        ] {
            checker.check(&pool, Duration::ZERO).await.unwrap();
            let result = status(&pool, Some(&checker)).await.unwrap();
            assert_eq!(result.state(), State::SecurityUpdateAvailable);
            assert!(result.succeeded_at.is_some() && !result.source_url.contains(['?', '#']));
            assert_eq!(result.last_error.is_some(), error.is_some());
            if let Some(expected) = error {
                assert!(result.last_error.unwrap().contains(expected));
            }
        }
        let row = update_check::get(&pool, &checker.source_key)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            evaluate(&row.snapshot.unwrap(), "99.0.0").state(),
            State::UpToDate
        );
        let list = requests.lock().unwrap();
        assert_eq!(list.len(), 5);
        assert_eq!(list[1][header::IF_NONE_MATCH], "\"one\"");
        assert!(list[1].contains_key(header::IF_MODIFIED_SINCE));
        for headers in list.iter() {
            assert_eq!(headers[header::USER_AGENT], "wormation-update-check");
            assert!(headers.keys().all(|h| matches!(
                h.as_str(),
                "user-agent" | "host" | "accept" | "if-none-match" | "if-modified-since"
            )));
        }
        task.abort();
    }

    #[test]
    fn invalid_sources() {
        for source in ["ftp://host/file", "https://user:pass@host/", "bad"] {
            assert!(Checker::new(true, source, None).is_err());
            assert!(Checker::new(true, DEFAULT_NOTES, Some(source)).is_err());
        }
    }
}
