//! Read-only inventory. The CLI holds one snapshot across all pages and tenants.
//! Interactive pages are advisory and can never authorize a cutover.
use crate::{Error, Result, packages::Artifact, plugin_replacement::RELEASES};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use wormation_db::{PgPool, Uuid};
use wormation_engine::{FlowDefinition, Node};
use wormation_nodes::Registry;

const PAGE: usize = 32;
const LAST_SECTION: i32 = 5;
// Guard against corrupt or out-of-band records before transferring them.
const MAX_DOCUMENT_BYTES: i32 = 32 * 1024 * 1024;

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Request {
    /// Omit for the first page. Follow next_cursor even on empty pages.
    #[serde(default)]
    pub cursor: String,
}

#[derive(Default, Serialize)]
pub struct Page {
    pub documents: u32,
    pub references: Vec<Reference>,
    pub next_cursor: String,
}

#[derive(Default, Serialize)]
pub struct Reference {
    pub source: String,
    pub object_id: Uuid,
    pub revision: String,
    pub member: Option<Uuid>,
    pub node_id: String,
    pub kind: String,
    pub behavior: Option<u32>,
    pub implicit: bool,
    pub status: &'static str,
    pub action: &'static str,
    pub editable: bool,
}

#[derive(sqlx::FromRow)]
struct Document {
    id: Uuid,
    seq: i64,
    source: String,
    revision: Option<String>,
    content: String,
    digest: Option<String>,
}

/// Historical names, replacement packages and last retired behavior.
const MANUAL: &[(&str, &str, u32)] = &[
    ("trigger.stravaActivity", "strava", 1),
    ("integration.discord", "discord", 2),
    ("integration.discordWebhook", "discord", 1),
    ("integration.discordApproval", "discord", 1),
];

/// Removed built-in kinds with the package that replaces them.
pub fn retired() -> impl Iterator<Item = (&'static str, &'static str)> {
    RELEASES
        .iter()
        .map(|release| {
            let package = release.target.split('.').nth(1).expect("tenant package");
            (release.native, package)
        })
        .chain(MANUAL.iter().map(|&(kind, package, _)| (kind, package)))
}

pub fn is_retired(kind: &str) -> bool {
    retired().any(|(retired, _)| retired == kind)
}

/// Historical identities remain inspectable after their executors are removed.
pub fn candidate(kind: &str, version: u32) -> bool {
    match version {
        0 => false,
        1 => is_retired(kind),
        _ => MANUAL
            .iter()
            .any(|&(name, _, last)| name == kind && version <= last),
    }
}

/// Prevent a directory component from taking over a retired built-in identity.
pub fn reserve_retired(registry: &mut Registry) {
    for (kind, package) in retired() {
        registry.disable(kind, format!(
            "Native `{kind}` was removed. Install the {package} plugin and replace the node in a draft before publishing."
        ));
    }
}

fn valid_pin(kind: &str) -> bool {
    let Some((name, pin)) = kind
        .strip_prefix("tenantpkg.")
        .and_then(|s| s.split_once('@'))
    else {
        return false;
    };
    let Some((version, digest)) = pin.split_once(':') else {
        return false;
    };
    name.split_once('.')
        .is_some_and(|(p, k)| !p.is_empty() && !k.is_empty())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        && semver::Version::parse(version).is_ok()
        && digest.len() == 64
        && digest.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Document {
    fn issue(&self) -> Reference {
        Reference {
            source: self.source.clone(),
            object_id: self.id,
            revision: self.revision.clone().unwrap_or_default(),
            status: "incomplete",
            action: "Inspect this snapshot on a compatible build. Verify its format, digest and node versions.",
            ..Default::default()
        }
    }

    fn inspect(&self, registry: &Registry, member: Option<Uuid>, node: &Node) -> Option<Reference> {
        let version = node.behavior_version.unwrap_or(1);
        let native = is_retired(&node.kind);
        let pin = node.kind.starts_with("tenantpkg.");
        if !native
            && !pin
            && !node.id.is_empty()
            && !node.kind.is_empty()
            && (node.behavior_version.is_none() || registry.resolve(node).is_some())
        {
            return None;
        }
        let mut row = self.issue();
        row.member = member;
        if node.id.is_empty() || node.id.len() > 512 || node.id.chars().any(char::is_control) {
            return Some(row);
        }
        row.node_id.clone_from(&node.id);
        if pin && node.kind.len() <= 512 && valid_pin(&node.kind) && node.behavior_version.is_none()
        {
            row.kind.clone_from(&node.kind);
            row.status = "artifact";
            row.action = "Retain the exact plugin version, credentials and grants.";
        } else if native {
            row.kind.clone_from(&node.kind);
            row.implicit = node.behavior_version.is_none();
            row.behavior = Some(version);
            if candidate(&node.kind, version) {
                row.status = "blocked";
                row.editable = matches!(self.source.as_str(), "draft" | "package-draft");
                row.action = match self.source.as_str() {
                    "draft" if MANUAL.iter().any(|(kind, _, _)| *kind == node.kind) => {
                        "Replace the node manually with a supported action, reconnect it, then test and publish."
                    }
                    "draft" => {
                        "Preview replacement in the saved draft, test, then publish separately."
                    }
                    "archived" => "Restore the archived flow before reviewing its draft.",
                    "published" => {
                        "Publish a tested replacement. Editing the draft leaves production unchanged."
                    }
                    "history" => "This revision contains a removed node and cannot run here.",
                    "package-draft" => {
                        "Review this member in the library draft and test a new release."
                    }
                    "package" | "release-member" => {
                        "Publish a migrated package and update callers. This release cannot run here."
                    }
                    "listener" => "Cancel the test listener or let it expire.",
                    _ => {
                        "This snapshot cannot resume or retry here. Review prior side effects before starting a new run."
                    }
                };
            }
        }
        Some(row)
    }

    fn visit(&self, registry: &Registry, mut emit: impl FnMut(Reference) -> bool) {
        // Inline loop bodies are ordinary nodes linked by body edges. Never
        // traverse arbitrary JSON (including examples or pinned payloads).
        let mut graph = |member, definition: FlowDefinition| {
            definition
                .nodes
                .iter()
                .filter_map(|n| self.inspect(registry, member, n))
                .all(&mut emit)
        };
        if self.source == "package" {
            let digest = hex::encode(Sha256::digest(self.content.as_bytes()));
            if self.digest.as_ref() == Some(&digest)
                && let Ok(artifact) = Artifact::decode(&self.content, registry)
                && self
                    .revision
                    .as_ref()
                    .is_some_and(|v| v == &artifact.version || v == &format!("test/{}", self.id))
            {
                for member in artifact.members {
                    if !graph(Some(member.key), member.definition) {
                        break;
                    }
                }
                return;
            }
        } else if let Ok(definition) = serde_json::from_str(&self.content) {
            graph(None, definition);
            return;
        }
        // Never propagate parser errors: they can contain credential data.
        emit(self.issue());
    }
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    tenant: Uuid,
    section: i32,
    id: Uuid,
    seq: i64,
    skip: usize,
}

pub async fn list(pool: &PgPool, registry: &Registry, tenant: Uuid, cursor: &str) -> Result<Page> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let result = page(&mut tx, registry, tenant, cursor).await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn page(
    db: &mut PgConnection,
    registry: &Registry,
    tenant: Uuid,
    cursor: &str,
) -> Result<Page> {
    let invalid = || Error::Invalid("Invalid inventory cursor; restart the scan.".into());
    let mut position = if cursor.is_empty() {
        // A detached partition looks exactly like an empty table to a query
        // against its parent. Require the same bounds as tenant provisioning.
        let covered: bool = sqlx::query_scalar(
            "SELECT count(DISTINCT i.inhparent)=3 FROM pg_inherits i
             JOIN pg_class c ON c.oid=i.inhrelid
             WHERE i.inhparent IN ('flows'::regclass,'flow_versions'::regclass,'flow_package_releases'::regclass)
               AND pg_get_expr(c.relpartbound,c.oid)=format('FOR VALUES IN (%L)',$1::uuid)",
        ).bind(tenant).fetch_one(&mut *db).await?;
        if !covered {
            return Err(Error::Conflict(
                "Incomplete inventory: verify tenant partitions.",
            ));
        }
        Cursor {
            tenant,
            section: 1,
            id: Uuid::nil(),
            seq: 0,
            skip: 0,
        }
    } else {
        let position: Cursor = serde_json::from_str(cursor).map_err(|_| invalid())?;
        if position.tenant != tenant
            || !(1..=LAST_SECTION).contains(&position.section)
            || position.seq < 0
        {
            return Err(invalid());
        }
        position
    };
    let mut result = Page::default();
    // Keyset pagination follows the tenant primary keys. Fetch a small
    // window even for tenants with large run snapshots or package members.
    const WINDOW: usize = 4;
    'scan: while position.section <= LAST_SECTION {
        let rows: Vec<Document> = sqlx::query_as(
            "SELECT id, seq, source,
                CASE WHEN revision ~ '^[0-9.]{1,64}$' OR revision='test/'||id::text THEN revision
                     WHEN section=4 AND revision='deployment/'||id::text THEN (
                         SELECT r.version FROM flow_package_releases d
                         JOIN flow_package_releases r ON r.tenant_id=d.tenant_id AND r.id=d.deployment_of
                         WHERE d.tenant_id=$1 AND d.id=doc.id AND r.version ~ '^[0-9.]{1,64}$'
                     ) END revision,
                CASE WHEN octet_length(coalesce(artifact,definition::text)) <= $6
                     THEN coalesce(artifact,definition::text) ELSE '' END content,
                CASE WHEN length(digest)=64 THEN digest END digest
             FROM node_behavior_documents doc WHERE tenant_id=$1 AND section=$2 AND (id,seq)>=($3,$4)
             ORDER BY id,seq LIMIT $5",
        )
        .bind(tenant)
        .bind(position.section)
        .bind(position.id)
        .bind(position.seq)
        .bind(WINDOW as i64)
        .bind(MAX_DOCUMENT_BYTES)
        .fetch_all(&mut *db)
        .await?;
        let done = rows.len() < WINDOW;
        for doc in rows {
            if (doc.id, doc.seq) != (position.id, position.seq) {
                position.skip = 0;
            }
            position.id = doc.id;
            position.seq = doc.seq;
            let mut seen = 0;
            let mut more = false;
            doc.visit(registry, |row| {
                seen += 1;
                if seen <= position.skip {
                    return true;
                }
                if result.references.len() == PAGE {
                    more = true;
                    return false;
                }
                result.references.push(row);
                true
            });
            if more {
                position.skip = seen - 1;
                break 'scan;
            }
            result.documents += 1;
            position.seq = doc.seq.checked_add(1).ok_or_else(invalid)?;
            position.skip = 0;
            if result.documents as usize == PAGE || result.references.len() == PAGE {
                break 'scan;
            }
        }
        if done {
            position.section += 1;
            position.id = Uuid::nil();
            position.seq = 0;
            position.skip = 0;
        }
    }
    if position.section <= LAST_SECTION {
        result.next_cursor = serde_json::to_string(&position).map_err(|_| invalid())?;
    }
    Ok(result)
}
