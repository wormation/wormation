use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Acquire, Postgres, QueryBuilder, Transaction, types::Json};
use wormation_engine::internal_table::{
    Combinator, FILTER_LIMIT, FilterClause, FilterGroup, Filters,
};

use crate::{Uuid, team};

use super::{
    CellPatch, Column, Error, Filter, FilterOperator, Kind, PAGE_BYTES, ROW_BYTES, ROW_LIMIT,
    Result, RowEdit, RowQuery, Schema, catalog::column_sql, sort, values,
};

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Row {
    pub id: Uuid,
    pub revision: i32,
    #[serde(skip)]
    row_position: i64,
    // Comparison values of a sorted page, kept only to build cursors.
    #[serde(skip)]
    #[sqlx(default)]
    sort_keys: Vec<Option<String>>,
    pub values: Json<BTreeMap<Uuid, Value>>,
}

#[derive(Debug, Serialize)]
pub struct RowPage {
    pub rows: Vec<Row>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
    #[serde(skip)]
    fingerprint: [u8; 32],
}

impl RowPage {
    pub fn cursor_after(&self, row: &Row) -> String {
        Cursor {
            fingerprint: self.fingerprint,
            after: (row.row_position, row.id),
            keys: row.sort_keys.clone(),
            revision: None,
        }
        .encode()
    }
}

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct CheckedFilter {
    column: Uuid,
    operator: FilterOperator,
    value: String,
    upper: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    members: Vec<String>,
}

fn filter_column<'a>(filter: &Filter, schema: &'a Schema) -> Result<&'a Column> {
    use FilterOperator::*;
    let column = schema.column(filter.column)?;
    let available = match filter.operator {
        Empty | NotEmpty => true,
        Equal | NotEqual => !column.kind.is_collection(),
        ContainsAny | ContainsAll | ContainsNone => column.kind.is_collection(),
        IsTrue | IsFalse => column.kind == Kind::Boolean,
        Contains | StartsWith | EndsWith | NotContains | NotStartsWith | NotEndsWith => {
            column.kind.is_text()
        }
        Less | Greater | Range => column.kind.ordered(),
    };
    if !available {
        return Err(Error::Invalid(format!(
            "{}: filter is not available for this type",
            column.name
        )));
    }
    Ok(column)
}

pub fn validate_filter_fields(filters: &Filters, schema: &Schema) -> Result<()> {
    match filters {
        Filters::Flat(filters) => {
            for (index, filter) in filters.iter().enumerate() {
                filter_column(filter, schema)
                    .map_err(|error| Error::Invalid(format!("filters.{}: {error}", index + 1)))?;
            }
        }
        Filters::Group(group) => {
            group.try_map(&mut |filter, path| {
                filter_column(filter, schema).map(|_| ()).map_err(|error| {
                    Error::Invalid(format!("{path}: {error} (column {})", filter.column))
                })
            })?;
        }
    }
    Ok(())
}

pub(super) fn check_filter(filter: &Filter, schema: &Schema) -> Result<CheckedFilter> {
    use FilterOperator::*;
    let column = filter_column(filter, schema)?;
    let mut members = Vec::new();
    let filter_value = if column.kind.is_collection() && filter.operator.takes_value() {
        members = values::members(column, &filter.value, None, true)?;
        if members.is_empty() {
            return Err(Error::Invalid(format!(
                "{}: select at least one entry",
                column.name
            )));
        }
        String::new()
    } else if filter.operator.takes_value() {
        values::filter_value(column, &filter.value)?
    } else {
        String::new()
    };
    if matches!(
        filter.operator,
        StartsWith | EndsWith | NotStartsWith | NotEndsWith
    ) && filter_value.is_empty()
    {
        return Err(Error::Invalid(format!(
            "{}: enter a nonempty prefix or suffix",
            column.name
        )));
    }
    Ok(CheckedFilter {
        column: column.id,
        operator: filter.operator,
        value: filter_value,
        members,
        upper: if filter.operator == Range {
            values::filter_value(column, &filter.upper)?
        } else {
            String::new()
        },
    })
}

pub(super) fn saved_filter(filter: &Filter, schema: &Schema) -> Result<Filter> {
    let checked = check_filter(filter, schema)?;
    let mut filter = filter.clone();
    if !checked.members.is_empty() {
        filter.value = Value::from(checked.members);
    }
    if filter.operator == FilterOperator::Equal && schema.column(filter.column)?.kind == Kind::Color
    {
        filter.value = Value::String(checked.value);
    }
    Ok(filter)
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    fingerprint: [u8; 32],
    after: (i64, Uuid),
    // Absent without a sort, so cursors from earlier versions stay valid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    keys: Vec<Option<String>>,
    // A compact export cursor can look up large sort keys on the next call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<i32>,
}

impl Cursor {
    fn decode(encoded: &str, fingerprint: [u8; 32], levels: usize, compact: bool) -> Result<Self> {
        // Three 256-character text values fit in 8 KiB, including escapes.
        let limit = if levels == 0 { 512 } else { 8192 };
        if encoded.len() <= limit
            && let Ok(raw) = URL_SAFE_NO_PAD.decode(encoded)
            && let Ok(cursor) = serde_json::from_slice::<Self>(&raw)
            && cursor.fingerprint == fingerprint
            && match cursor.revision {
                Some(_) => compact && levels > 0 && cursor.keys.is_empty(),
                None => cursor.keys.len() == levels,
            }
        {
            return Ok(cursor);
        }
        Err(Error::Conflict(
            "the row cursor is stale or doesn't match this query; restart paging".into(),
        ))
    }

    fn encode(&self) -> String {
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).expect("fixed cursor fields serialize"))
    }
}

fn row_fields(columns: &[Column]) -> String {
    let pairs = columns
        .iter()
        .map(|column| {
            let identifier = column_sql(column.id);
            let value = column.kind.sql_value(&identifier);
            format!(
                "CASE WHEN {identifier} IS NULL THEN '{{}}'::jsonb
                  ELSE jsonb_build_object('{}', {value}) END",
                column.id
            )
        })
        .collect::<Vec<_>>()
        .join(" || ");
    if pairs.is_empty() {
        "id, revision, row_position, '{}'::jsonb AS values".into()
    } else {
        format!("id, revision, row_position, {pairs} AS values")
    }
}

pub async fn get_row(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    row: Uuid,
) -> Result<Row> {
    let fields = row_fields(&schema.columns);
    let mut query = QueryBuilder::new(format!(
        "SELECT {fields} FROM {} WHERE tenant_id = ",
        schema.relation
    ));
    query.push_bind(tenant).push(" AND id = ").push_bind(row);
    query
        .build_query_as()
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Missing("row"))
}

pub(super) fn checked_filters(schema: &Schema, input: &Filters) -> Result<Filters<CheckedFilter>> {
    if matches!(input, Filters::Flat(filters) if filters.len() > FILTER_LIMIT) {
        return Err(Error::Invalid(
            "a page allows 1–100 rows and at most 64 filters".into(),
        ));
    }
    Ok(match input {
        Filters::Flat(filters) => {
            let mut filters = filters
                .iter()
                .enumerate()
                .map(|(index, filter)| {
                    check_filter(filter, schema)
                        .map_err(|error| Error::Invalid(format!("filters.{}: {error}", index + 1)))
                })
                .collect::<Result<Vec<_>>>()?;
            filters.sort_unstable();
            filters.dedup();
            Filters::Flat(filters)
        }
        Filters::Group(group) => Filters::Group(group.try_map(&mut |filter, path| {
            check_filter(filter, schema).map_err(|error| Error::Invalid(format!("{path}: {error}")))
        })?),
    })
}

pub(super) fn apply_filters(
    query: &mut QueryBuilder<Postgres>,
    schema: &Schema,
    filters: &Filters<CheckedFilter>,
) -> Result<()> {
    match filters {
        Filters::Flat(filters) => {
            for filter in filters {
                query.push(" AND ");
                apply_filter(query, schema.column(filter.column)?, filter);
            }
        }
        Filters::Group(group) => {
            query.push(" AND ");
            apply_group(query, schema, group)?;
        }
    }
    Ok(())
}

// PostgreSQL's generic plan cannot estimate a bound array's selectivity.
// On ordered pages it can scan the whole position index for two rare tags.
// Let PostgreSQL cost membership queries with their actual operands.
fn cache_statement(filters: &Filters<CheckedFilter>) -> bool {
    fn reusable(group: &FilterGroup<CheckedFilter>) -> bool {
        group.children().iter().all(|child| match child {
            FilterClause::Group(nested) => reusable(nested),
            FilterClause::Condition(condition) => condition.members.is_empty(),
        })
    }
    match filters {
        Filters::Flat(conditions) => conditions.iter().all(|c| c.members.is_empty()),
        Filters::Group(group) => reusable(group),
    }
}

pub async fn row_exists(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    input: &Filters,
) -> Result<bool> {
    let filters = checked_filters(schema, input)?;
    let mut query = QueryBuilder::new(format!(
        "SELECT count(*) FROM (SELECT 1 FROM {} WHERE tenant_id = ",
        schema.relation
    ));
    query.push_bind(tenant);
    apply_filters(&mut query, schema, &filters)?;
    query.push(" LIMIT 1) AS matches");
    Ok(query
        .build_query_scalar::<i64>()
        .persistent(cache_statement(&filters))
        .fetch_one(&mut **tx)
        .await?
        > 0)
}

/// A single statement keeps the result consistent even while writers change
/// the sort order. Await the consumer before reading more from PostgreSQL.
pub async fn stream_rows<F: Future<Output = Result<()>> + Send>(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    filters: &Filters,
    order: &[super::Sort],
    mut consume: impl FnMut(Row) -> F + Send,
) -> Result<()> {
    let filters = checked_filters(schema, filters)?;
    let levels = sort::check(order, schema)?;
    let fields = row_fields(&schema.columns);
    let mut query = QueryBuilder::new(format!(
        "SELECT {fields} FROM {} WHERE tenant_id = ",
        schema.relation
    ));
    query.push_bind(tenant);
    apply_filters(&mut query, schema, &filters)?;
    sort::push_order(&mut query, &levels);
    let mut records = query
        .build_query_as::<Row>()
        .persistent(false)
        .fetch(&mut **tx);
    while let Some(row) = records.try_next().await? {
        consume(row).await?;
    }
    Ok(())
}

pub async fn list_rows(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    input: &RowQuery,
    byte_limit: usize,
) -> Result<RowPage> {
    list_rows_with_context(tx, tenant, schema, input, byte_limit, &[]).await
}

/// Keep regular cursors stable and bind CSV pages to their output options.
pub async fn list_rows_with_context(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    input: &RowQuery,
    byte_limit: usize,
    cursor_context: &[u8],
) -> Result<RowPage> {
    let limit = input.limit.unwrap_or(50);
    if !(1..=ROW_LIMIT).contains(&limit) {
        return Err(Error::Invalid(
            "a page allows 1–100 rows and at most 64 filters".into(),
        ));
    }
    let filters = checked_filters(schema, &input.filters)?;
    let search = input
        .search
        .as_deref()
        .map(str::trim)
        .filter(|search| !search.is_empty());
    if search.is_some_and(|search| search.chars().count() > 100 || search.contains('\0')) {
        return Err(Error::Invalid(
            "row search is limited to 100 characters".into(),
        ));
    }
    let label = input
        .label_column
        .and_then(|id| schema.column(id).ok())
        .filter(|column| column.kind.is_text());
    let levels = sort::check(&input.sort, schema)?;
    let mut identity = serde_json::to_vec(&(
        tenant,
        schema.table.id,
        schema.table.revision,
        &filters,
        search,
        label.map(|column| column.id),
    ))
    .expect("validated query fields serialize");
    if !levels.is_empty() {
        identity.extend(serde_json::to_vec(&input.sort).expect("sort serializes"));
    }
    identity.extend_from_slice(cursor_context);
    let fingerprint: [u8; 32] = Sha256::digest(identity).into();
    let compact = !cursor_context.is_empty();
    let mut after = input
        .cursor
        .as_deref()
        .map(|cursor| Cursor::decode(cursor, fingerprint, levels.len(), compact))
        .transpose()?;
    if let Some(cursor) = &mut after
        && let Some(revision) = cursor.revision
    {
        let mut lookup = QueryBuilder::new("SELECT id");
        sort::select_keys(&mut lookup, &levels);
        lookup
            .push(format!(" FROM {} WHERE tenant_id = ", schema.relation))
            .push_bind(tenant)
            .push(" AND id = ")
            .push_bind(cursor.after.1)
            .push(" AND revision = ")
            .push_bind(revision);
        let (_, keys): (Uuid, Vec<Option<String>>) = lookup
            .build_query_as()
            .persistent(false)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| {
                Error::Conflict("the last exported row changed; restart paging".into())
            })?;
        cursor.keys = keys;
    }
    let fields = row_fields(&schema.columns);
    let mut query = QueryBuilder::new(format!("SELECT {fields}"));
    sort::select_keys(&mut query, &levels);
    query
        .push(format!(" FROM {} WHERE tenant_id = ", schema.relation))
        .push_bind(tenant);
    if let Some(cursor) = &after {
        query.push(" AND ");
        sort::push_after(&mut query, &levels, &cursor.keys, cursor.after);
    }
    apply_filters(&mut query, schema, &filters)?;
    if let Some(search) = search {
        query
            .push(" AND (strpos(id::text, lower(")
            .push_bind(search)
            .push(")) > 0");
        if let Some(label) = label {
            query
                .push(" OR strpos(lower(")
                .push(column_sql(label.id))
                .push("), lower(")
                .push_bind(search)
                .push(")) > 0");
        }
        query.push(")");
    }
    sort::push_order(&mut query, &levels);
    query.push(" LIMIT ").push_bind((limit + 1) as i64);
    let mut records = query
        .build_query_as::<Row>()
        .persistent(levels.is_empty() && cache_statement(&filters))
        .fetch(&mut **tx);
    let mut rows = Vec::new();
    let mut used = 2;
    let mut has_more = false;
    while let Some(row) = records.try_next().await? {
        used += encoded_size(&row)? + 1;
        if rows.len() == limit || used > byte_limit.min(PAGE_BYTES) {
            if rows.is_empty() {
                return Err(Error::Limit("the row exceeds the response byte budget"));
            }
            has_more = true;
            break;
        }
        rows.push(row);
    }
    let mut page = RowPage {
        rows,
        has_more,
        next_cursor: None,
        fingerprint,
    };
    if has_more && let Some(row) = page.rows.last() {
        let next = page.cursor_after(row);
        // MCP may wrap the native cursor in a hex-encoded continuation for a
        // split cell. Leave space for both cursors and the response envelope.
        page.next_cursor = Some(if compact && next.len() > 2048 {
            Cursor {
                fingerprint,
                after: (row.row_position, row.id),
                keys: Vec::new(),
                revision: Some(row.revision),
            }
            .encode()
        } else {
            next
        });
    }
    Ok(page)
}

pub async fn link_labels(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    rows: &[Row],
) -> Result<BTreeMap<Uuid, BTreeMap<Uuid, String>>> {
    let mut labels: BTreeMap<_, BTreeMap<_, _>> = BTreeMap::new();
    for column in &schema.columns {
        let (Some(target), Some(label)) = (column.target_table, column.label_column) else {
            continue;
        };
        let linked_rows: Vec<_> = rows
            .iter()
            .filter_map(|row| {
                let target = row
                    .values
                    .0
                    .get(&column.id)?
                    .as_str()?
                    .parse::<Uuid>()
                    .ok()?;
                Some((row.id, target))
            })
            .collect();
        if linked_rows.is_empty() {
            continue;
        }
        let target = super::row_schema(tx, tenant, target, false).await?;
        if !target.column(label).is_ok_and(|label| label.kind.is_text()) {
            continue;
        }
        let label_column = column_sql(label);
        let ids = linked_rows.iter().map(|(_, id)| *id).collect::<Vec<_>>();
        let mut query = QueryBuilder::new(format!(
            "SELECT id, left({label_column}, 200) FROM {} WHERE tenant_id = ",
            target.relation
        ));
        query
            .push_bind(tenant)
            .push(" AND id = ANY(")
            .push_bind(ids)
            .push(")")
            .push(format!(" AND {label_column} <> ''"));
        let matches: BTreeMap<_, _> = query
            .build_query_as::<(Uuid, String)>()
            .fetch_all(&mut **tx)
            .await?
            .into_iter()
            .collect();
        for (row, id) in linked_rows {
            if let Some(label) = matches.get(&id) {
                labels
                    .entry(row)
                    .or_default()
                    .insert(column.id, label.clone());
            }
        }
    }
    Ok(labels)
}

fn apply_group(
    query: &mut QueryBuilder<Postgres>,
    schema: &Schema,
    group: &FilterGroup<CheckedFilter>,
) -> Result<()> {
    query.push("(");
    for (index, child) in group.children().iter().enumerate() {
        if index != 0 {
            query.push(match group.combinator {
                Combinator::And => " AND ",
                Combinator::Or => " OR ",
            });
        }
        match child {
            FilterClause::Group(group) => apply_group(query, schema, group)?,
            FilterClause::Condition(filter) => {
                apply_filter(query, schema.column(filter.column)?, filter);
            }
        }
    }
    query.push(")");
    Ok(())
}

fn apply_filter(query: &mut QueryBuilder<Postgres>, column: &Column, filter: &CheckedFilter) {
    if let Some(operator) = filter.operator.negates() {
        query.push("(");
        apply_operator(query, column, filter, operator);
        query.push(") IS NOT TRUE");
    } else {
        apply_operator(query, column, filter, filter.operator);
    }
}

fn apply_operator(
    query: &mut QueryBuilder<Postgres>,
    column: &Column,
    filter: &CheckedFilter,
    operator: FilterOperator,
) {
    use FilterOperator::*;
    let name = column_sql(column.id);
    match operator {
        ContainsAny | ContainsAll | ContainsNone => {
            if operator == ContainsNone {
                query.push("NOT (");
            }
            query
                .push(name)
                .push(if operator == ContainsAll {
                    " @> "
                } else {
                    " && "
                })
                .push_bind(&filter.members)
                .push("::text[]");
            if operator == ContainsNone {
                query.push(")");
            }
        }
        Contains => {
            query
                .push(format!("strpos(lower({name}), lower("))
                .push_bind(&filter.value)
                .push(")) > 0");
        }
        StartsWith => {
            query
                .push(format!("starts_with(lower({name}), lower("))
                .push_bind(&filter.value)
                .push("))");
        }
        EndsWith => {
            query
                .push(format!(
                    "starts_with(reverse(lower({name})), reverse(lower("
                ))
                .push_bind(&filter.value)
                .push(")))");
        }
        NotEqual | NotContains | NotStartsWith | NotEndsWith => {
            unreachable!("replaced by the condition they negate")
        }
        Equal => column.equality(query, &filter.value, false),
        Empty | NotEmpty | IsTrue | IsFalse => {
            query.push(name).push(match operator {
                Empty => " IS NULL",
                NotEmpty => " IS NOT NULL",
                IsTrue => " IS TRUE",
                _ => " IS FALSE",
            });
        }
        Less | Greater | Range => {
            let symbol = match operator {
                Less => " < ",
                Greater => " > ",
                _ => " BETWEEN ",
            };
            query.push(format!("{name}{symbol}"));
            bind_cast(query, &filter.value, column.kind);
            if operator == Range {
                query.push(" AND ");
                bind_cast(query, &filter.upper, column.kind);
            }
        }
    }
}

fn bind_cast(query: &mut QueryBuilder<Postgres>, value: &str, kind: Kind) {
    query.push_bind(value).push("::text::").push(kind.cast());
}

fn encoded_size(row: &Row) -> Result<usize> {
    serde_json::to_vec(row)
        .map(|data| data.len())
        .map_err(|_| Error::Invalid("row cannot be encoded as JSON".into()))
}

pub fn validate_create_size(cells: &CellPatch) -> Result<()> {
    let row = Row {
        id: Uuid::nil(),
        revision: 1,
        row_position: 0,
        sort_keys: Vec::new(),
        values: Json(cells.values.clone()),
    };
    if encoded_size(&row)? > ROW_BYTES {
        return Err(Error::Limit(
            "a row can contain at most 64 KiB of encoded data",
        ));
    }
    Ok(())
}

pub async fn existing_ids(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    table: Uuid,
    ids: Vec<Uuid>,
) -> Result<std::collections::HashSet<Uuid>> {
    let target = super::row_schema(tx, tenant, table, false).await?;
    let mut query = QueryBuilder::new(format!(
        "SELECT id FROM {} WHERE tenant_id = ",
        target.relation
    ));
    let found = query
        .push_bind(tenant)
        .push(" AND id = ANY(")
        .push_bind(ids)
        .push(")")
        .build_query_scalar::<Uuid>()
        .fetch_all(&mut **tx)
        .await?;
    Ok(found.into_iter().collect())
}

/// Keep the locked catalog snapshot in sync between batches of one import.
pub async fn append_batch(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    actor: Option<Uuid>,
    schema: &mut Schema,
    batch: Vec<CellPatch>,
) -> Result<()> {
    let changes = batch
        .into_iter()
        .map(|cells| RowEdit::Create { cells })
        .collect::<Vec<_>>();
    let inserted = edit_rows(tx, tenant, actor, schema, &changes).await?;
    schema.table.row_count += inserted.len() as i32;
    Ok(())
}

enum Assignment {
    Clear,
    Scalar(String),
    Collection(Vec<String>),
}

impl Assignment {
    fn bind(&self, query: &mut QueryBuilder<Postgres>, kind: Kind) {
        match self {
            Self::Clear => {
                query.push("NULL");
            }
            Self::Scalar(value) => bind_cast(query, value, kind),
            Self::Collection(members) => {
                query.push_bind(members).push("::text[]");
            }
        }
    }
}

fn assignments<'a>(
    schema: &'a Schema,
    cells: &CellPatch,
    previous: Option<&Row>,
) -> Result<Vec<(&'a Column, Assignment)>> {
    if cells.values.len() + cells.clear.len() > 64 {
        return Err(Error::Invalid(
            "a row allows at most 64 cell changes".into(),
        ));
    }
    let mut changes = Vec::with_capacity(cells.values.len() + cells.clear.len());
    for (id, value) in &cells.values {
        let column = schema.column(*id)?;
        if cells.clear.contains(id) {
            return Err(Error::Invalid(format!(
                "{}: cannot set and clear the same cell",
                column.name
            )));
        }
        let next = if column.kind.is_collection() {
            Assignment::Collection(values::members(
                column,
                value,
                previous.and_then(|r| r.values.get(id)),
                false,
            )?)
        } else {
            Assignment::Scalar(values::value(column, value)?)
        };
        changes.push((column, next));
    }
    for id in &cells.clear {
        changes.push((schema.column(*id)?, Assignment::Clear));
    }
    Ok(changes)
}

fn add_guard(query: &mut QueryBuilder<Postgres>, tenant: Uuid, id: Uuid, revision: Option<i32>) {
    query
        .push(" WHERE tenant_id = ")
        .push_bind(tenant)
        .push(" AND id = ")
        .push_bind(id);
    if let Some(revision) = revision {
        query.push(" AND revision = ").push_bind(revision);
    }
}

async fn absent_row(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    id: Uuid,
) -> Result<Error> {
    let mut query = QueryBuilder::new(format!("SELECT 1 FROM {}", schema.relation));
    add_guard(&mut query, tenant, id, None);
    let present = query
        .build_query_scalar::<i32>()
        .fetch_optional(&mut **tx)
        .await?
        .is_some();
    Ok(if present {
        Error::Conflict("the row changed; reload before editing".into())
    } else {
        Error::Missing("row")
    })
}

// row_schema(..., true) serializes writers on the table metadata row. Keep
// lookup and mutation in that transaction, including for repeated batch keys.
async fn upsert_target(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    keys: &[Uuid],
    cells: &CellPatch,
) -> Result<Option<Uuid>> {
    if keys.is_empty() || keys.len() > 64 {
        return Err(Error::Invalid("select 1–64 conflict key columns".into()));
    }
    let mut query = QueryBuilder::new(format!(
        "SELECT id FROM {} WHERE tenant_id = ",
        schema.relation
    ));
    query.push_bind(tenant);
    for id in keys {
        let column = schema.column(*id)?;
        if column.kind.is_collection() {
            return Err(Error::Invalid("collections cannot be upsert keys".into()));
        }
        let input = cells
            .values
            .get(id)
            .filter(|v| !v.is_null())
            .ok_or_else(|| Error::Invalid("missing upsert conflict key value".into()))?;
        query.push(" AND ");
        column.equality(&mut query, &values::value(column, input)?, true);
    }
    query.push(" LIMIT 2");
    let ids = query
        .build_query_scalar::<Uuid>()
        .fetch_all(&mut **tx)
        .await?;
    match ids.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some(*id)),
        _ => Err(Error::Invalid(
            "multiple rows match the upsert conflict keys".into(),
        )),
    }
}

/// Caller holds the catalog's write lock and owns commit/rollback. The worker
/// commits node output in this same transaction.
pub async fn edit_rows(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    actor: Option<Uuid>,
    schema: &Schema,
    changes: &[RowEdit],
) -> Result<Vec<Row>> {
    if changes.is_empty() || changes.len() > ROW_LIMIT {
        return Err(Error::Invalid(
            "write between 1 and 100 rows per batch".into(),
        ));
    }
    let mut count = schema.table.row_count;
    let mut results = Vec::with_capacity(changes.len());
    for change in changes {
        let resolved;
        let change = if let RowEdit::Upsert { keys, cells } = change {
            resolved = match upsert_target(tx, tenant, schema, keys, cells).await? {
                Some(id) => RowEdit::Update {
                    id,
                    revision: None,
                    cells: cells.clone(),
                },
                None => RowEdit::Create {
                    cells: cells.clone(),
                },
            };
            &resolved
        } else {
            change
        };
        match change {
            RowEdit::Upsert { .. } => unreachable!("upsert resolved above"),
            RowEdit::Create { cells } => {
                if count >= 100_000 {
                    return Err(Error::Limit("a table can have at most 100,000 rows"));
                }
                let cells = assignments(schema, cells, None)?;
                let mut query =
                    QueryBuilder::new(format!("INSERT INTO {} (tenant_id", schema.relation));
                for (column, _) in &cells {
                    query.push(", ").push(column_sql(column.id));
                }
                query.push(") VALUES (").push_bind(tenant);
                for (column, value) in &cells {
                    query.push(", ");
                    value.bind(&mut query, column.kind);
                }
                query.push(") RETURNING ").push(row_fields(&schema.columns));
                let inserted = query.build_query_as::<Row>().fetch_one(&mut **tx).await;
                let row = inserted.map_err(|error| invalid_link(schema, error))?;
                audit(tx, tenant, actor, schema, "table.row.create", &row).await?;
                results.push(row);
                count += 1;
            }
            RowEdit::Update {
                id,
                revision,
                cells,
            } => {
                // The catalog write lock also covers the previous selections
                // for this row, including a preceding upsert in this batch.
                let previous = if cells.values.keys().any(|id| {
                    schema
                        .column(*id)
                        .is_ok_and(|c| c.kind == Kind::MultiSelect)
                }) {
                    Some(get_row(tx, tenant, schema, *id).await?)
                } else {
                    None
                };
                let cells = assignments(schema, cells, previous.as_ref())?;
                let mut query = QueryBuilder::new(format!(
                    "UPDATE {} SET revision = revision + 1",
                    schema.relation
                ));
                for (column, value) in &cells {
                    query.push(", ").push(column_sql(column.id)).push(" = ");
                    value.bind(&mut query, column.kind);
                }
                add_guard(&mut query, tenant, *id, *revision);
                query.push(" RETURNING ").push(row_fields(&schema.columns));
                let updated = query
                    .build_query_as::<Row>()
                    .fetch_optional(&mut **tx)
                    .await;
                let Some(row) = updated.map_err(|error| invalid_link(schema, error))? else {
                    return Err(absent_row(tx, tenant, schema, *id).await?);
                };
                audit(tx, tenant, actor, schema, "table.row.update", &row).await?;
                results.push(row);
            }
            RowEdit::Delete { id, revision } => {
                let mut query = QueryBuilder::new(format!("DELETE FROM {}", schema.relation));
                add_guard(&mut query, tenant, *id, *revision);
                query.push(" RETURNING id, revision, row_position, '{}'::jsonb AS values");
                let mut savepoint = tx.begin().await?;
                let deleted = match query
                    .build_query_as::<Row>()
                    .fetch_optional(&mut *savepoint)
                    .await
                {
                    Ok(row) => {
                        savepoint.commit().await?;
                        row
                    }
                    Err(error) => {
                        savepoint.rollback().await?;
                        return Err(referenced_row(tx, tenant, schema, error).await?);
                    }
                };
                let Some(row) = deleted else {
                    return Err(absent_row(tx, tenant, schema, *id).await?);
                };
                audit(tx, tenant, actor, schema, "table.row.delete", &row).await?;
                results.push(row);
                count -= 1;
            }
        }
    }
    if count != schema.table.row_count {
        sqlx::query("UPDATE internal_tables SET row_count = $3 WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(schema.table.id)
            .bind(count)
            .execute(&mut **tx)
            .await?;
    }
    Ok(results)
}

fn link_constraint(error: &sqlx::Error) -> Option<Uuid> {
    let sqlx::Error::Database(database) = error else {
        return None;
    };
    if !matches!(database.code().as_deref(), Some("23503" | "23001")) {
        return None;
    }
    database
        .constraint()?
        .strip_prefix("it_link_")?
        .parse()
        .ok()
}

fn invalid_link(schema: &Schema, error: sqlx::Error) -> Error {
    if let Some(conflict) = super::indexes::violation(schema, &error) {
        return conflict;
    }
    if let Some(id) = link_constraint(&error)
        && let Ok(column) = schema.column(id)
    {
        return Error::Invalid(format!("{}: linked row is unavailable", column.name));
    }
    error.into()
}

async fn referenced_row(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    error: sqlx::Error,
) -> Result<Error> {
    let Some(column) = link_constraint(&error) else {
        return Ok(error.into());
    };
    let link: Option<(String, String)> = sqlx::query_as(
        "SELECT t.name, c.name FROM internal_table_columns c JOIN internal_tables t
           ON (t.tenant_id, t.id) = (c.tenant_id, c.table_id)
         WHERE c.tenant_id = $1 AND c.target_table = $2 AND c.id = $3",
    )
    .bind(tenant)
    .bind(schema.table.id)
    .bind(column)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(Error::Conflict(match link {
        Some((source, column)) => format!("the row is referenced by “{column}” in “{source}”"),
        None => "the row is referenced by a link in another table".into(),
    }))
}

async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    actor: Option<Uuid>,
    schema: &Schema,
    action: &str,
    row: &Row,
) -> Result<()> {
    if encoded_size(row)? > ROW_BYTES {
        return Err(Error::Limit(
            "a row can contain at most 64 KiB of encoded data",
        ));
    }
    team::audit(
        &mut **tx,
        tenant,
        actor,
        action,
        Some(schema.table.id),
        &json!({"row_id": row.id}),
    )
    .await?;
    Ok(())
}
