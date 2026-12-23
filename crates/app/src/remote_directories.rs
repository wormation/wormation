use crate::{Error, Result};
use sqlx::types::Json;
use std::time::Duration;
use wormation_db::{
    PgPool, Uuid,
    remote_directories::{Listing, active},
};

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub credential_id: String,
    pub jump_id: Option<String>,
    pub path: Option<String>,
    pub protocol: String,
    #[serde(default)]
    pub include_files: bool,
}

struct Pending(PgPool, Uuid, Uuid);

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn remote_listing_checks_tenant_version_and_cancellation(pool: PgPool) {
    let tenant = wormation_db::DEFAULT_TENANT_ID;
    let credential: Uuid = sqlx::query_scalar(
        "INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta)
        VALUES(gen_random_uuid(),$1,'Browse','sshPassword','{}','test','{}') RETURNING id",
    )
    .bind(tenant)
    .fetch_one(&pool)
    .await
    .unwrap();
    let request = || Request {
        credential_id: credential.to_string(),
        protocol: "ssh".into(),
        path: None,
        include_files: false,
        jump_id: None,
    };
    assert!(browse(&pool, Uuid::new_v4(), request()).await.is_err());
    for protocol in ["sftp", "ftp", "telnet"] {
        let request = Request {
            protocol: protocol.into(),
            ..request()
        };
        assert!(browse(&pool, tenant, request).await.is_err());
    }
    assert!(
        browse(
            &pool,
            tenant,
            Request {
                path: Some("{{ $json.dir }}".into()),
                ..request()
            }
        )
        .await
        .is_err()
    );
    assert!(
        wormation_db::remote_directories::claim(&pool)
            .await
            .unwrap()
            .is_none()
    );
    let db = pool.clone();
    let input = request();
    let task = tokio::spawn(async move { browse(&db, tenant, input).await });
    let job = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(job) = wormation_db::remote_directories::claim(&pool)
                .await
                .unwrap()
            {
                break job;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(active(&pool, tenant, job.id).await.unwrap());
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        wormation_db::recovery::pending(&mut tx, tenant)
            .await
            .unwrap()
            .as_deref(),
        Some("remote browsing")
    );
    tx.rollback().await.unwrap();
    sqlx::query("UPDATE credentials SET updated_at=clock_timestamp() WHERE id=$1")
        .bind(credential)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!active(&pool, tenant, job.id).await.unwrap());
    task.abort();
    let _ = task.await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM remote_directory_jobs)")
            .fetch_one(&pool)
            .await
            .unwrap()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
impl Drop for Pending {
    fn drop(&mut self) {
        let Self(pool, tenant, id) = self;
        let (pool, tenant, id) = (pool.clone(), *tenant, *id);
        tokio::spawn(async move {
            let _ = sqlx::query("DELETE FROM remote_directory_jobs WHERE tenant_id=$1 AND id=$2")
                .bind(tenant)
                .bind(id)
                .execute(&pool)
                .await;
        });
    }
}

pub async fn browse(pool: &PgPool, tenant: Uuid, input: Request) -> Result<Listing> {
    let parse = |s: &str| {
        Uuid::parse_str(s).map_err(|_| Error::Invalid("Select a saved credential".into()))
    };
    let credential = parse(&input.credential_id)?;
    let jump = input.jump_id.as_deref().map(parse).transpose()?;
    let kinds: &[&str] = match input.protocol.as_str() {
        "ssh" if jump != Some(credential) => &["sshPassword", "sshPrivateKey"],
        "sftp" if jump.is_none() => &["sftp"],
        "ftp" if jump.is_none() => &["ftp"],
        _ => return Err(Error::Invalid("Check protocol and jump credential".into())),
    };
    let path = input.path.unwrap_or_default();
    if path.len() > 4096 || path.contains('\0') || path.contains("{{") {
        return Err(Error::Invalid("Enter a literal directory path".into()));
    }
    let id = Uuid::new_v4();
    let inserted=sqlx::query("INSERT INTO remote_directory_jobs(id,tenant_id,credential_id,credential_version,jump_id,jump_version,path,include_files)
        SELECT $1,c.tenant_id,c.id,c.updated_at,h.id,h.updated_at,$5,$7 FROM credentials c
        LEFT JOIN credentials h ON h.tenant_id=c.tenant_id AND h.id=$4 AND h.type IN ('sshPassword','sshPrivateKey')
        WHERE c.tenant_id=$2 AND c.id=$3 AND ($4 IS NULL OR h.id IS NOT NULL)
        AND c.type=ANY($6)")
        .bind(id).bind(tenant).bind(credential).bind(jump).bind(path).bind(kinds).bind(input.include_files).execute(pool).await?;
    if inserted.rows_affected() != 1 {
        return Err(Error::NotFound("remote credential"));
    }
    let _pending = Pending(pool.clone(), tenant, id);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let row:Option<(Option<Json<Listing>>,Option<String>)>=sqlx::query_as(
            "SELECT result,error FROM remote_directory_jobs WHERE tenant_id=$1 AND id=$2 AND expires_at>clock_timestamp()")
            .bind(tenant).bind(id).fetch_optional(pool).await?;
        match row {
            Some((Some(list), _)) if active(pool, tenant, id).await? => {
                if input.include_files && list.files.is_none() {
                    return Err(Error::Conflict(
                        "Worker does not support file browsing. Enter the path manually.",
                    ));
                }
                return Ok(list.0);
            }
            Some((_, Some(reason))) => return Err(Error::Invalid(reason)),
            Some((None, None)) => continue,
            _ => break,
        }
    }
    Err(Error::Conflict(
        "Directory unavailable. Check the worker and credentials or enter the path manually.",
    ))
}
