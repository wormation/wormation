use std::collections::{BTreeMap, HashSet};

pub mod export;
pub mod import;

fn csv_delimiter(value: &str) -> Result<u8> {
    match value {
        "" | "," => Ok(b','),
        ";" => Ok(b';'),
        "\t" => Ok(b'\t'),
        _ => Err(Error::Invalid("choose comma, semicolon or tab".into())),
    }
}

use serde::Serialize;
use wormation_db::{PgPool, Uuid, internal_tables as store};
use wormation_engine::{
    FlowDefinition, Node,
    internal_table::{Config, KIND, Operation},
};

pub use store::{Error, Result, delete_folder, directory, folder_page, move_table, save_folder};

pub fn require_author(
    definition: &FlowDefinition,
    access: store::Access,
) -> crate::Result<store::Access> {
    author_access(definition.nodes.iter(), access)
}

fn author_access<'a>(
    nodes: impl Iterator<Item = &'a Node>,
    access: store::Access,
) -> crate::Result<store::Access> {
    let mut required = store::Access::None;
    let mut kv_read = false;
    let mut kv_write = false;
    for node in nodes {
        let kv = node.kind == wormation_engine::state::KV_KIND;
        let keys = wormation_expr::kv_references(&node.kind, &node.config)
            .map_err(|e| crate::Error::Invalid(e.to_string()))?;
        kv_read |= kv || !keys.is_empty();
        kv_write |= kv && matches!(node.config["operation"].as_str(), Some("set" | "delete"));
        if node.kind != KIND {
            continue;
        }
        let writes = serde_json::from_value::<Operation>(node.config["operation"].clone())
            .is_ok_and(Operation::writes);
        if !access.permits(writes) {
            return Err(crate::Error::Permission(if writes {
                "configuring or testing internal table writes requires tables:read and tables:write"
            } else {
                "configuring or testing internal tables requires tables:read"
            }));
        }
        if writes {
            required = store::Access::Write;
        } else if required == store::Access::None {
            required = store::Access::Read;
        }
    }
    if kv_read && !access.permits_kv(kv_write) {
        return Err(crate::Error::Permission(if kv_write {
            "KV Store changes require kv:read and kv:write"
        } else {
            "KV Store reads require kv:read"
        }));
    }
    Ok(required.with_kv(kv_read, kv_write))
}

pub async fn diagnostics(
    pool: &PgPool,
    tenant: Uuid,
    definition: &FlowDefinition,
) -> crate::Result<Vec<String>> {
    if !definition.nodes.iter().any(|node| node.kind == KIND) {
        return Ok(Vec::new());
    }
    let mut tx = pool.begin().await?;
    let warnings = diagnostics_in(&mut tx, tenant, definition).await?;
    tx.commit().await?;
    Ok(warnings)
}

pub async fn diagnostics_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    definition: &FlowDefinition,
) -> crate::Result<Vec<String>> {
    diagnostics_nodes(tx, tenant, definition.nodes.iter()).await
}

async fn diagnostics_nodes<'a>(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    nodes: impl Iterator<Item = &'a Node>,
) -> crate::Result<Vec<String>> {
    let mut warnings = Vec::new();
    for node in nodes.filter(|node| node.kind == KIND) {
        let error = match Config::pagination(&node.config, node.behavior_version.unwrap_or(1))
            .and_then(|_| Config::parse(&node.config))
        {
            Err(error) => Some(error),
            Ok(config) => match store::row_schema(tx, tenant, config.table_id, false).await {
                Err(Error::Missing(_)) => {
                    Some("internal table is unavailable; select a table in this tenant".into())
                }
                Err(error) => return Err(crate::Error::Invalid(error.to_string())),
                Ok(schema) => config
                    .mapped_columns()
                    .find_map(|id| schema.column(id).err())
                    .or_else(|| {
                        (config.operation == Operation::Upsert
                            && config
                                .keys
                                .iter()
                                .any(|id| schema.column(*id).is_ok_and(|c| c.kind.is_collection())))
                        .then(|| Error::Invalid("collections cannot be upsert keys".into()))
                    })
                    .or_else(|| store::validate_filter_fields(&config.filters, &schema).err())
                    .map(|error| error.to_string()),
            },
        };
        if let Some(error) = error {
            warnings.push(format!("{}: {error}", node.id));
        }
    }
    Ok(warnings)
}

pub async fn check_execution(
    pool: &PgPool,
    tenant: Uuid,
    definition: &FlowDefinition,
    access: store::Access,
) -> crate::Result<store::Access> {
    check_execution_scope(pool, tenant, definition, access, None).await
}

pub async fn check_execution_scope(
    pool: &PgPool,
    tenant: Uuid,
    definition: &FlowDefinition,
    access: store::Access,
    scope: Option<&HashSet<&str>>,
) -> crate::Result<store::Access> {
    let nodes = || {
        definition
            .nodes
            .iter()
            .filter(|node| scope.is_none_or(|scope| scope.contains(node.id.as_str())))
    };
    let required = author_access(nodes(), access)?;
    if !required.permits(false) {
        return Ok(required);
    }
    let mut tx = pool.begin().await?;
    store::set_timeouts(&mut tx)
        .await
        .map_err(|error| crate::Error::Invalid(error.to_string()))?;
    let issues = diagnostics_nodes(&mut tx, tenant, nodes()).await?;
    tx.commit().await?;
    if let Some(issue) = issues.into_iter().next() {
        return Err(crate::Error::Invalid(issue));
    }
    Ok(required)
}

#[derive(Serialize)]
pub struct Row {
    #[serde(flatten)]
    pub data: store::Row,
    pub link_labels: BTreeMap<Uuid, String>,
}

#[derive(Serialize)]
pub struct Page {
    pub rows: Vec<Row>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
}

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    table: Uuid,
    query: &store::RowQuery,
    byte_limit: usize,
    include_labels: bool,
) -> Result<Page> {
    let mut tx = pool.begin().await?;
    store::set_timeouts(&mut tx).await?;
    let schema = store::row_schema(&mut tx, tenant, table, false).await?;
    let mut page = store::list_rows(&mut tx, tenant, &schema, query, byte_limit).await?;
    let mut labels = if include_labels {
        store::link_labels(&mut tx, tenant, &schema, &page.rows).await?
    } else {
        BTreeMap::new()
    };
    tx.commit().await?;
    let mut rows = Vec::new();
    let mut used = 2;
    for data in std::mem::take(&mut page.rows) {
        let row = Row {
            link_labels: labels.remove(&data.id).unwrap_or_default(),
            data,
        };
        used += serde_json::to_vec(&row)
            .expect("stored rows serialize")
            .len()
            + 1;
        if used > byte_limit.min(store::PAGE_BYTES) {
            let Some(previous): Option<&Row> = rows.last() else {
                return Err(Error::Limit("the row exceeds the response byte budget"));
            };
            page.has_more = true;
            page.next_cursor = Some(page.cursor_after(&previous.data));
            break;
        }
        rows.push(row);
    }
    Ok(Page {
        rows,
        has_more: page.has_more,
        next_cursor: page.next_cursor,
    })
}

pub async fn get(pool: &PgPool, tenant: Uuid, table: Uuid, row: Uuid) -> Result<Row> {
    let mut tx = pool.begin().await?;
    store::set_timeouts(&mut tx).await?;
    let schema = store::row_schema(&mut tx, tenant, table, false).await?;
    let data = store::get_row(&mut tx, tenant, &schema, row).await?;
    let result = with_labels(&mut tx, tenant, &schema, data).await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn edit(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    table: Uuid,
    change: store::RowEdit,
) -> Result<Row> {
    if matches!(
        change,
        store::RowEdit::Update { revision: None, .. }
            | store::RowEdit::Delete { revision: None, .. }
    ) {
        return Err(Error::Invalid("provide the expected row revision".into()));
    }
    let mut tx = pool.begin().await?;
    store::set_timeouts(&mut tx).await?;
    let schema = store::row_schema(&mut tx, tenant, table, true).await?;
    let data = store::edit_rows(&mut tx, tenant, actor, &schema, &[change])
        .await?
        .pop()
        .expect("single update returns one row");
    let result = with_labels(&mut tx, tenant, &schema, data).await?;
    tx.commit().await?;
    Ok(result)
}

async fn with_labels(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    schema: &store::Schema,
    row: store::Row,
) -> Result<Row> {
    let mut labels = store::link_labels(tx, tenant, schema, std::slice::from_ref(&row)).await?;
    Ok(Row {
        link_labels: labels.remove(&row.id).unwrap_or_default(),
        data: row,
    })
}
