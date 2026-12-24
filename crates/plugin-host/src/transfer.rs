//! No file data crosses the component interface.
use bytes::Bytes;
use futures_util::TryStreamExt;
use serde::Deserialize;
use serde_json::Value;
use wormation_db::{PgPool, Uuid, binary};
use wormation_nodes::NodeResult;

pub(super) struct Upload {
    pub grant: Option<&'static str>,
    pub content_type: String,
    pub length: u64,
    pub body: reqwest::Body,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "camelCase")]
enum Metadata {
    Related {
        media_type: String,
        metadata: Value,
    },
    Form {
        format: Form,
        field: String,
        filename: String,
        media_type: String,
    },
    Raw {
        format: Raw,
        media_type: String,
    },
}

// Separate shapes reject duplicate keys and mixed or null fields. Keep
// the original untagged Drive contract independent of new format validation.
#[derive(Deserialize)]
enum Form {
    #[serde(rename = "form-data")]
    FormData,
}

#[derive(Deserialize)]
enum Raw {
    #[serde(rename = "raw")]
    Raw,
}

pub(super) const FORM: &str = "binary-upload-form-data";
pub(super) const RAW: &str = "binary-upload-raw";

struct Framing {
    grant: Option<&'static str>,
    content_type: String,
    prefix: String,
    suffix: String,
}

fn framing(json: &str) -> Result<Framing, String> {
    if json.len() > 65536 {
        return Err("upload metadata too large".into());
    }
    let data: Metadata = serde_json::from_str(json).map_err(|_| "invalid multipart metadata")?;
    let media = match &data {
        Metadata::Related { media_type, .. }
        | Metadata::Form { media_type, .. }
        | Metadata::Raw { media_type, .. } => media_type,
    };
    if media.contains(char::is_control) {
        return Err("invalid multipart metadata".into());
    }
    let mime: mime::Mime = media.parse().map_err(|_| "invalid upload media type")?;
    if !matches!(data, Metadata::Related { .. })
        && (mime.type_() == mime::STAR
            || mime.subtype() == mime::STAR
            || media.contains(',')
            || mime.get_param("boundary").is_some())
    {
        return Err("invalid upload media type".into());
    }
    let boundary = format!("wormation-{}", Uuid::new_v4().simple());
    let (grant, subtype, headers) = match data {
        Metadata::Related { metadata, .. } => {
            if !metadata.is_object() {
                return Err("invalid multipart metadata".into());
            }
            (
                None,
                "related",
                format!(
                    "Content-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}"
                ),
            )
        }
        Metadata::Form {
            format: Form::FormData,
            field,
            filename,
            ..
        } => {
            if !(1..=64).contains(&field.len())
                || !field
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                || !(1..=255).contains(&filename.len())
                || matches!(filename.as_str(), "." | "..")
                || filename.contains(['"', '/', '\\'])
                || filename.contains(char::is_control)
            {
                return Err("invalid upload field or filename".into());
            }
            (
                Some(FORM),
                "form-data",
                format!(
                    "Content-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\""
                ),
            )
        }
        Metadata::Raw {
            format: Raw::Raw, ..
        } => {
            return Ok(Framing {
                grant: Some(RAW),
                content_type: mime.to_string(),
                prefix: String::new(),
                suffix: String::new(),
            });
        }
    };
    Ok(Framing {
        grant,
        content_type: format!("multipart/{subtype}; boundary={boundary}"),
        prefix: format!("--{boundary}\r\n{headers}\r\nContent-Type: {mime}\r\n\r\n"),
        suffix: format!("\r\n--{boundary}--\r\n"),
    })
}

pub(super) async fn upload(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    id: Uuid,
    json: &str,
) -> Result<Upload, String> {
    let Framing {
        grant,
        content_type,
        prefix,
        suffix,
    } = framing(json)?;
    let size = binary::size_in_run(pool, tenant, run, id)
        .await
        .map_err(|_| "could not check binary reference")?
        .ok_or("binary reference unavailable for this run")?;
    if !(0..=5_000_000).contains(&size) {
        return Err("upload exceeds 5,000,000 bytes".into());
    }
    let length = size as u64 + prefix.len() as u64 + suffix.len() as u64;
    let pool = pool.clone();
    let stream = async_stream::stream! {
        if !prefix.is_empty() { yield Ok::<_,std::io::Error>(Bytes::from(prefix)); }
        let mut chunks=binary::chunks(&pool,tenant,id);
        let mut remaining=size;
        loop {
            match chunks.try_next().await {
                Ok(Some(chunk)) if chunk.len() as i64 <= remaining => {
                    remaining-=chunk.len() as i64;
                    yield Ok(chunk);
                }
                Ok(None) if remaining==0 => break,
                _ => { yield Err(std::io::Error::other("binary source interrupted"));return; }
            }
        }
        if !suffix.is_empty() { yield Ok(Bytes::from(suffix)); }
    };
    Ok(Upload {
        body: reqwest::Body::wrap_stream(stream),
        length,
        grant,
        content_type,
    })
}

/// Hold downloads in a transaction until the guest returns valid references.
/// A trap, cancellation or invalid result drops the transaction.
#[derive(Default)]
pub(super) struct Pending {
    tx: Option<binary::Staging>,
    objects: Vec<Uuid>,
    bytes: i64,
    failed: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Fence<'a> {
    pub tenant: Uuid,
    pub installation: Uuid,
    /// Revision and digest of a reviewed development build.
    pub dev: Option<(Uuid, [u8; 32])>,
    pub claim: wormation_db::queue::Claim,
    pub kind: &'a str,
}

impl Pending {
    pub async fn download(
        &mut self,
        pool: &PgPool,
        tenant: Uuid,
        run: Uuid,
        response: reqwest::Response,
        limit: u32,
        secrets: Vec<&str>,
    ) -> Result<String, String> {
        let limit = i64::from(limit).min(binary::MAX_BYTES - self.bytes);
        if self.failed
            || limit <= 0
            || !response.status().is_success()
            || response
                .content_length()
                .is_some_and(|size| size > limit as u64)
        {
            return Err("download failed or exceeds binary limit".into());
        }
        self.failed = true;
        if self.tx.is_none() {
            self.tx = Some(pool.begin().await.map_err(|_| "binary store unavailable")?);
        }
        let mut remaining = limit;
        let mut tail = Vec::new();
        let stream = response
            .bytes_stream()
            .map_err(|_| "download interrupted".to_owned())
            .and_then(move |bytes| {
                remaining -= bytes.len() as i64;
                let result = if remaining < 0 || reflected(&mut tail, &bytes, &secrets) {
                    Err("download rejected".into())
                } else {
                    Ok(bytes)
                };
                std::future::ready(result)
            });
        let reference = binary::write_in(self.tx.as_mut().unwrap(), tenant, run, stream)
            .await
            .map_err(|_| "could not persist download")?;
        self.objects.push(reference.id);
        self.bytes += reference.size;
        self.failed = false;
        Ok(serde_json::json!({"id":reference.id,"size":reference.size}).to_string())
    }

    pub async fn finish(self, result: &NodeResult, fence: Option<Fence<'_>>) -> Result<(), String> {
        let Some(mut tx) = self.tx else { return Ok(()) };
        let items = match result {
            NodeResult::Output(items) | NodeResult::OutputWithErrors { output: items, .. } => items,
            _ => return Err("downloads require output items".into()),
        };
        if self.failed
            || self.objects.iter().any(|id| {
                !items
                    .values()
                    .flatten()
                    .any(|item| item["binary"]["id"] == id.to_string())
            })
        {
            return Err("incomplete or unreferenced download".into());
        }
        let fence = fence.ok_or("download requires an active claim")?;
        if let Some(build) = fence.dev {
            wormation_db::plugins_dev::hold(
                &mut tx,
                fence.tenant,
                fence.installation,
                fence.claim.id,
            )
            .await
            .map_err(|_| "could not validate download")?;
            super::extended::dev_authority(
                &mut *tx,
                fence.tenant,
                fence.installation,
                build,
                Some(fence.claim),
                fence.kind,
                Some("binary-download"),
            )
            .await?;
        } else if !wormation_db::plugin_network::active_invocation(
            &mut *tx,
            fence.tenant,
            fence.installation,
            fence.claim,
            fence.kind,
            Some("binary-download"),
        )
        .await
        .map_err(|_| "could not validate download")?
        {
            return Err("download approval or invocation expired".into());
        }
        tx.commit()
            .await
            .map_err(|_| "could not commit downloads".into())
    }
}

fn reflected(tail: &mut Vec<u8>, bytes: &[u8], secrets: &[&str]) -> bool {
    let max = secrets
        .iter()
        .map(|value| value.len())
        .max()
        .unwrap_or_default();
    if max == 0 {
        return false;
    }
    tail.extend_from_slice(bytes);
    if secrets.iter().any(|value| {
        !value.is_empty()
            && tail
                .windows(value.len())
                .any(|part| part == value.as_bytes())
    }) {
        return true;
    }
    tail.drain(..tail.len().saturating_sub(max - 1));
    false
}

#[test]
fn upload_metadata_is_unambiguous_and_bounded() {
    use serde_json::json;
    let form = json!({"format":"form-data","mediaType":"text/plain","field":"a_2-","filename":"Résumé 例.txt"});
    let wire = framing(&form.to_string()).unwrap();
    assert_eq!(wire.grant, Some(FORM));
    assert!(
        wire.prefix
            .contains("name=\"a_2-\"; filename=\"Résumé 例.txt\"")
    );
    let raw = r#"{"format":"raw","mediaType":"application/octet-stream"}"#;
    let wire = framing(raw).unwrap();
    assert_eq!(wire.grant, Some(RAW));
    assert!(wire.prefix.is_empty() && wire.suffix.is_empty());
    let mut padded = raw.to_owned() + &" ".repeat(65536 - raw.len());
    assert!(framing(&padded).is_ok());
    padded.push(' ');
    assert!(framing(&padded).is_err());
    for (key, values) in [
        (
            "filename",
            vec![
                "",
                ".",
                "..",
                "a/b",
                "a\\b",
                "a\"b",
                "a\r\n",
                "a\0",
                &"é".repeat(128),
            ],
        ),
        ("field", vec!["", "x:y", "a b", "é", &"x".repeat(65)]),
        (
            "mediaType",
            vec![
                "",
                "*/*",
                "text/plain, text/html",
                "text/plain\n",
                "multipart/form-data; boundary=a",
            ],
        ),
        ("format", vec!["raw", "related", "unknown"]),
    ] {
        for value in values {
            let mut bad = form.clone();
            bad[key] = json!(value);
            assert!(framing(&bad.to_string()).is_err(), "{bad}");
        }
    }
    for invalid in [
        r#"{"format":"raw","mediaType":"text/plain","metadata":{}}"#,
        r#"{"format":"raw","mediaType":"text/plain","filename":null}"#,
        r#"{"format":"raw","format":"raw","mediaType":"text/plain"}"#,
        r#"{"format":"raw","mediaType":"text/plain","mediaType":"text/html"}"#,
    ] {
        assert!(framing(invalid).is_err());
    }
}

#[test]
fn non_utf8_reflections_cross_chunk_boundaries() {
    let mut tail = vec![];
    let secrets = ["sentinel", ""];
    assert!(!reflected(&mut tail, b"\xff\x00sen", &secrets));
    assert!(reflected(&mut tail, b"tinel\xfe", &secrets));
}

#[cfg(test)]
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn scoped_streams_commit_only_referenced_files(pool: PgPool) {
    use http_body_util::BodyExt;
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use wormation_db::{DEFAULT_TENANT_ID as TENANT, flows, queue};
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "transfer",
            definition: &Default::default(),
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let run = queue::enqueue(
        &pool,
        TENANT,
        flow.id,
        queue::Start::new("manual", queue::RunMode::Manual),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let claim = queue::claim_next(&pool, "transfer")
        .await
        .unwrap()
        .unwrap()
        .claim();
    use wormation_db::plugins;
    let kind = "plugin.files.download";
    let plugins::UploadResult::Installed(version) = plugins::upload(
        &pool,
        TENANT,
        plugins::Upload {
            package: "files",
            version: "1.0.0",
            kinds: &[kind.into()],
            digest: &[1; 32],
            component: &[1],
            recipes: Default::default(),
            hosts: &[],
            credential: false,
            tenant_hosts: false,
            hosts_from_credentials: false,
            icon: "",
            icons: json!({}),
        },
    )
    .await
    .unwrap() else {
        panic!("installation failed")
    };
    let fence = Some(Fence {
        tenant: TENANT,
        installation: version.installation,
        dev: None,
        claim,
        kind,
    });
    sqlx::query("UPDATE plugin_versions SET enabled=true,operation_requests=$1,operation_grants=$1 WHERE installation=$2")
        .bind(json!({kind:["binary-download"]})).bind(version.installation).execute(&pool).await.unwrap();
    // A real short HTTP body, or a token split between frames, must also
    // discard earlier, otherwise valid files from the same invocation.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 1024];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n\xffpartial")
            .await
            .unwrap();
    });
    let short = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("http://{address}/"))
        .send()
        .await
        .unwrap();
    server.await.unwrap();
    let frames = futures_util::stream::iter([
        Ok::<_, std::io::Error>(Bytes::from_static(b"\xffsen")),
        Ok(Bytes::from_static(b"tinel\xfe")),
    ]);
    let reflected = http::Response::new(reqwest::Body::wrap_stream(frames)).into();
    for bad in [short, reflected] {
        let mut batch = Pending::default();
        let first = http::Response::new(vec![42]).into();
        let reference: Value = serde_json::from_str(
            &batch
                .download(&pool, TENANT, run, first, 1, vec![])
                .await
                .unwrap(),
        )
        .unwrap();
        let error = batch
            .download(&pool, TENANT, run, bad, 100, vec!["sentinel"])
            .await
            .unwrap_err();
        assert_eq!(error, "could not persist download");
        let output =
            NodeResult::Output([("main".into(), vec![json!({"binary":reference})])].into());
        assert!(batch.finish(&output, fence).await.is_err());
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM binary_objects WHERE run_id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }
    let data = Bytes::from(vec![0xff; 5_000_000]);
    let response = || reqwest::Response::from(http::Response::new(data.clone()));
    let mut pending = Pending::default();
    assert!(
        pending
            .download(&pool, TENANT, run, response(), 4_999_999, vec![])
            .await
            .is_err()
    );
    let reference: Value = serde_json::from_str(
        &pending
            .download(&pool, TENANT, run, response(), 5_000_000, vec![])
            .await
            .unwrap(),
    )
    .unwrap();
    let id = reference["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(binary::size(&pool, TENANT, id).await.unwrap(), None);
    pending
        .finish(
            &NodeResult::Output([("main".into(), vec![json!({"binary":reference})])].into()),
            fence,
        )
        .await
        .unwrap();
    let meta = r#"{"mediaType":"application/octet-stream","metadata":{"name":"fixture.bin"}}"#;
    for (tenant, owner) in [(Uuid::new_v4(), run), (TENANT, Uuid::new_v4())] {
        assert!(upload(&pool, tenant, owner, id, meta).await.is_err());
    }
    let upload_body = upload(&pool, TENANT, run, id, meta).await.unwrap();
    let interrupted = upload(
        &pool,
        TENANT,
        run,
        id,
        r#"{"format":"raw","mediaType":"text/plain"}"#,
    )
    .await
    .unwrap();
    let body = upload_body.body.collect().await.unwrap().to_bytes();
    assert_eq!(body.len() as u64, upload_body.length);
    let start = body.iter().position(|b| *b == 0xff).unwrap();
    assert!(
        std::str::from_utf8(&body[..start])
            .unwrap()
            .contains(r#"{"name":"fixture.bin"}"#)
    );
    assert_eq!(
        Sha256::digest(&body[start..start + data.len()]),
        Sha256::digest(&data)
    );
    sqlx::query("DELETE FROM binary_chunks WHERE tenant_id=$1 AND object_id=$2")
        .bind(TENANT)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(interrupted.body.collect().await.is_err());
    let mut orphan = Pending::default();
    let value: Value = serde_json::from_str(
        &orphan
            .download(
                &pool,
                TENANT,
                run,
                reqwest::Response::from(http::Response::new(vec![1])),
                1,
                vec![],
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        orphan
            .finish(&NodeResult::Output(Default::default()), fence)
            .await
            .is_err()
    );
    assert_eq!(
        binary::size(
            &pool,
            TENANT,
            value["id"].as_str().unwrap().parse().unwrap()
        )
        .await
        .unwrap(),
        None
    );
    for sql in [
        "UPDATE plugin_versions SET operation_grants='{}'",
        "UPDATE runs SET cancel_requested=true",
    ] {
        sqlx::query("UPDATE plugin_versions SET operation_grants=operation_requests")
            .execute(&pool)
            .await
            .unwrap();
        let mut staged = Pending::default();
        let file: Value = serde_json::from_str(
            &staged
                .download(
                    &pool,
                    TENANT,
                    run,
                    reqwest::Response::from(http::Response::new(vec![7])),
                    1,
                    vec![],
                )
                .await
                .unwrap(),
        )
        .unwrap();
        sqlx::query(sql).execute(&pool).await.unwrap();
        let output = NodeResult::Output([("main".into(), vec![json!({"binary":file})])].into());
        assert!(
            staged
                .finish(&output, fence)
                .await
                .unwrap_err()
                .contains("expired")
        );
        assert_eq!(
            binary::size(&pool, TENANT, file["id"].as_str().unwrap().parse().unwrap())
                .await
                .unwrap(),
            None
        );
    }
    let big = binary::write(
        &pool,
        TENANT,
        run,
        futures_util::stream::iter([Ok(data), Ok(Bytes::from_static(b"x"))]),
    )
    .await
    .unwrap();
    assert!(
        upload(&pool, TENANT, run, big.id, meta)
            .await
            .err()
            .unwrap()
            .contains("5,000,000")
    );
}
