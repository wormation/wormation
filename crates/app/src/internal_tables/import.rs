//! Strict, bounded CSV import shared by TableService and management MCP.
use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;
use wormation_db::{
    PgPool, Uuid,
    internal_tables::{self as store, Column, Error, Kind, Result},
};

pub struct Source {
    pub table: Uuid,
    pub revision: i32,
    pub csv: String,
    pub delimiter: String,
    pub mapping: Vec<String>,
}

#[derive(Default, Debug, Serialize)]
pub struct Preview {
    pub headers: Vec<String>,
    pub suggestions: Vec<String>,
    pub samples: Vec<Vec<String>>,
    pub count: u32,
    pub errors: Vec<String>,
    pub truncated: bool,
}

impl Preview {
    fn error(&mut self, message: String) {
        if self.errors.len() < 20 {
            self.errors.push(message);
        } else {
            self.truncated = true;
        }
    }
}

// Unlike the workflow CSV reader, imports must reject stray or unclosed quotes.
struct Records<'a> {
    rest: &'a str,
    delimiter: u8,
}

impl<'a> Records<'a> {
    fn new(source: &'a Source) -> Result<Self> {
        if source.csv.len() > 10 * 1024 * 1024 {
            return Err(Error::Limit("CSV files cannot exceed 10 MiB"));
        }
        let delimiter = match source.delimiter.as_str() {
            "" | "," => b',',
            ";" => b';',
            "\t" => b'\t',
            _ => return Err(Error::Invalid("choose comma, semicolon or tab".into())),
        };
        Ok(Self {
            rest: source.csv.strip_prefix('\u{feff}').unwrap_or(&source.csv),
            delimiter,
        })
    }

    fn read(&mut self, record: u32) -> Result<Option<Vec<String>>> {
        let invalid = || {
            Error::Invalid(format!(
                "Invalid quoting or line ending at record {record} (header = 0)"
            ))
        };
        while let Some(tail) = self
            .rest
            .strip_prefix('\n')
            .or_else(|| self.rest.strip_prefix("\r\n"))
        {
            self.rest = tail;
        }
        if self.rest.is_empty() {
            return Ok(None);
        }
        let mut fields = Vec::new();
        loop {
            if fields.len() == 64 {
                return Err(Error::Limit("CSV allows at most 64 columns"));
            }
            let mut field = String::new();
            if let Some(mut tail) = self.rest.strip_prefix('"') {
                loop {
                    let (part, after) = tail.split_once('"').ok_or_else(invalid)?;
                    field.push_str(part);
                    if let Some(next) = after.strip_prefix('"') {
                        field.push('"');
                        tail = next;
                    } else {
                        self.rest = after;
                        break;
                    }
                }
            } else {
                let end = self
                    .rest
                    .bytes()
                    .position(|b| b == self.delimiter || matches!(b, b'"' | b'\r' | b'\n'))
                    .unwrap_or(self.rest.len());
                field.push_str(&self.rest[..end]);
                self.rest = &self.rest[end..];
            }
            fields.push(field);
            if self.rest.starts_with(char::from(self.delimiter)) {
                self.rest = &self.rest[1..];
            } else if self.rest.is_empty() {
                break;
            } else {
                self.rest = self
                    .rest
                    .strip_prefix('\n')
                    .or_else(|| self.rest.strip_prefix("\r\n"))
                    .ok_or_else(invalid)?;
                break;
            }
        }
        Ok(Some(fields))
    }

    fn headers(&mut self) -> Result<Vec<String>> {
        let mut seen = HashSet::new();
        let headers = self
            .read(0)?
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.trim().to_owned())
            .collect::<Vec<_>>();
        if headers.is_empty()
            || headers.iter().any(|h| {
                h.is_empty() || h.len() > 128 || h.chars().any(char::is_control) || !seen.insert(h)
            })
        {
            return Err(Error::Invalid(
                "Use distinct nonblank headers up to 128 bytes without control characters".into(),
            ));
        }
        Ok(headers)
    }
}

fn convert(column: &Column, raw: &str) -> Result<Value> {
    if raw.len() > store::ROW_BYTES {
        return Err(Error::Invalid(format!(
            "{}: shorten the field to fit a 64 KiB row",
            column.name
        )));
    }
    let invalid = |expected: &str| Error::Invalid(format!("{}: expected {expected}", column.name));
    let value = match column.kind {
        Kind::Int | Kind::Rating => {
            Value::from(raw.parse::<i32>().map_err(|_| invalid("a whole number"))?)
        }
        Kind::Float => Value::Number(
            raw.parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .ok_or_else(|| invalid("a finite number"))?,
        ),
        Kind::Boolean => Value::Bool(raw.parse().map_err(|_| invalid("true or false"))?),
        Kind::Json | Kind::Tags | Kind::MultiSelect => {
            serde_json::from_str(raw).map_err(|_| invalid("valid JSON"))?
        }
        _ => Value::String(raw.into()),
    };
    let normalized = store::validate_cell(column, &value)?;
    Ok(if column.kind.is_collection() {
        serde_json::from_str(&normalized).map_err(|_| invalid("a JSON array of strings"))?
    } else if value.is_string() && column.kind != Kind::Json {
        Value::String(normalized)
    } else {
        value
    })
}

fn mapping<'a>(
    source: &Source,
    schema: &'a store::Schema,
    width: usize,
) -> Result<Vec<Option<&'a Column>>> {
    if source.revision != schema.table.revision {
        return Err(Error::Conflict(
            "Table changed. Reload the table, map columns and preview again.".into(),
        ));
    }
    if source.mapping.len() != width || source.mapping.iter().all(|id| id == "ignore") {
        return Err(Error::Invalid(
            "Map at least one column and explicitly ignore unused fields".into(),
        ));
    }
    let mut seen = HashSet::new();
    source
        .mapping
        .iter()
        .map(|id| {
            if id == "ignore" {
                return Ok(None);
            }
            let id = id.parse().map_err(|_| {
                Error::Invalid("Choose a destination or Ignore for every header".into())
            })?;
            if !seen.insert(id) {
                return Err(Error::Invalid("Map each destination only once".into()));
            }
            schema.column(id).map(Some)
        })
        .collect()
}

fn sample(value: &str) -> String {
    let mut end = value.len().min(48);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    if end == value.len() {
        value.into()
    } else {
        format!("{}…", &value[..end])
    }
}

type Links = HashMap<Uuid, Vec<(u32, usize, Uuid)>>;

async fn check_links(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    links: &mut Links,
    result: &mut Preview,
) -> Result<()> {
    if links.is_empty() {
        return Ok(());
    }
    for (table, entries) in links.drain() {
        let ids = entries.iter().map(|entry| entry.2).collect();
        let found = store::existing_ids(tx, tenant, table, ids).await?;
        for (row, index, id) in entries {
            if !found.contains(&id) {
                result.error(format!(
                    "Record {row}, {}: choose an existing linked row ID",
                    result.headers[index]
                ));
            }
        }
    }
    Ok(())
}

pub async fn preview(pool: &PgPool, tenant: Uuid, source: &Source) -> Result<Preview> {
    let mut tx = pool.begin().await?;
    store::set_timeouts(&mut tx).await?;
    let schema = store::row_schema(&mut tx, tenant, source.table, false).await?;
    inspect(&mut tx, tenant, source, &schema).await
}

async fn inspect(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    source: &Source,
    schema: &store::Schema,
) -> Result<Preview> {
    let mut records = Records::new(source)?;
    let mut result = Preview {
        headers: records.headers()?,
        ..Preview::default()
    };
    if source.revision != schema.table.revision {
        return Err(Error::Conflict(
            "Table changed. Reload the table and preview again.".into(),
        ));
    }
    let columns = if source.mapping.is_empty() {
        for header in &result.headers {
            let mut matches = schema
                .columns
                .iter()
                .filter(|c| &c.key == header || &c.name == header);
            result
                .suggestions
                .push(match (matches.next(), matches.next()) {
                    (Some(c), None) => c.id.to_string(),
                    _ => String::new(),
                });
        }
        vec![None; result.headers.len()]
    } else {
        mapping(source, schema, result.headers.len())?
    };
    let mut links = Links::new();
    let mut unique = HashMap::<Uuid, (Vec<u32>, Vec<String>)>::new();
    let mut sample_budget = 24 * 1024;
    while let Some(fields) = records.read(result.count + 1)? {
        result.count += 1;
        let row = result.count;
        if row > 10_000 {
            return Err(Error::Limit("CSV allows at most 10,000 records"));
        }
        if fields.len() != columns.len() {
            return Err(Error::Invalid(format!(
                "Record {row}: expected {} fields",
                columns.len()
            )));
        }
        let mut cells = store::CellPatch::default();
        let mut samples = Vec::new();
        for (i, raw) in fields.iter().enumerate() {
            let mut display = String::new();
            if let Some(column) = columns[i]
                && !raw.is_empty()
            {
                match convert(column, raw) {
                    Ok(value) => {
                        if column.index_mode == store::IndexMode::Unique {
                            let (records, values) = unique.entry(column.id).or_default();
                            records.push(row);
                            values.push(store::validate_cell(column, &value)?);
                        }
                        if let Some(table) = column.target_table
                            && let Some(id) = value.as_str().and_then(|s| s.parse().ok())
                        {
                            links.entry(table).or_default().push((row, i, id));
                        }
                        if row <= 10 {
                            display = sample(&value.to_string());
                        }
                        cells.values.insert(column.id, value);
                    }
                    Err(error) => {
                        result.error(format!("Record {row}, {} → {error}", result.headers[i]))
                    }
                }
            } else if row <= 10 && source.mapping.is_empty() {
                display = sample(raw);
            }
            if row <= 10 {
                let cost = Value::String(display.clone()).to_string().len();
                if cost <= sample_budget {
                    sample_budget -= cost;
                } else {
                    display = "…".into();
                }
                samples.push(display);
            }
        }
        if row <= 10 {
            result.samples.push(samples);
        }
        if let Err(error) = store::validate_create_size(&cells) {
            result.error(format!("Record {row}: {error}"));
        }
        if row.is_multiple_of(store::ROW_LIMIT as u32) {
            check_links(tx, tenant, &mut links, &mut result).await?;
        }
    }
    check_links(tx, tenant, &mut links, &mut result).await?;
    for column in &schema.columns {
        if let Some((records, values)) = unique.get(&column.id) {
            for ord in store::unique_conflicts(tx, tenant, schema, column.id, values).await? {
                result.error(format!(
                    "Record {}, {}: duplicate value in unique column",
                    records[ord as usize - 1],
                    column.name
                ));
            }
        }
    }
    if result.count == 0 {
        return Err(Error::Invalid("Include at least one data record".into()));
    }
    schema.check_capacity(result.count)?;
    Ok(result)
}

pub async fn commit(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    source: &Source,
) -> Result<u32> {
    if source.mapping.is_empty() {
        return Err(Error::Invalid("Explicit mapping required".into()));
    }
    let mut tx = pool.begin().await?;
    store::set_timeouts(&mut tx).await?;
    let mut schema = store::row_schema(&mut tx, tenant, source.table, true).await?;
    let result = inspect(&mut tx, tenant, source, &schema).await?;
    if let Some(error) = result.errors.into_iter().next() {
        return Err(Error::Invalid(error));
    }
    let columns = mapping(source, &schema, result.headers.len())?
        .into_iter()
        .map(|c| c.cloned())
        .collect::<Vec<_>>();
    let mut records = Records::new(source)?;
    records.headers()?;
    let mut batch = Vec::with_capacity(store::ROW_LIMIT);
    for row in 1..=result.count {
        let fields = records
            .read(row)?
            .ok_or_else(|| Error::Invalid("Missing record".into()))?;
        let mut cells = store::CellPatch::default();
        for (column, raw) in columns.iter().zip(fields) {
            if let Some(column) = column
                && !raw.is_empty()
            {
                cells.values.insert(column.id, convert(column, &raw)?);
            }
        }
        batch.push(cells);
        if batch.len() == store::ROW_LIMIT || row == result.count {
            store::append_batch(
                &mut tx,
                tenant,
                actor,
                &mut schema,
                std::mem::take(&mut batch),
            )
            .await?;
        }
    }
    tx.commit().await?;
    Ok(result.count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn csv_preserves_types_and_rejects_coercion() {
        let value = |kind, raw: &str| {
            convert(
                &Column {
                    index_mode: store::IndexMode::None,
                    id: Uuid::nil(),
                    name: "Field".into(),
                    key: "key".into(),
                    kind,
                    length: None,
                    target_table: None,
                    label_column: None,
                    settings: None,
                },
                raw,
            )
        };
        for (kind, raw, expected) in [
            (Kind::Boolean, "false", json!(false)),
            (Kind::Int, "0", json!(0)),
            (Kind::Text, " 0012 ", json!(" 0012 ")),
            (Kind::Text, "=1+1", json!("=1+1")),
            (Kind::Json, "null", Value::Null),
            (Kind::Json, "\"ok\"", json!("ok")),
            (
                Kind::Bigint,
                "9223372036854775807",
                json!("9223372036854775807"),
            ),
            (Kind::Color, "aabbcc", json!("#AABBCC")),
        ] {
            assert_eq!(value(kind, raw).unwrap(), expected);
        }
        for (kind, raw) in [
            (Kind::Int, "1,000"),
            (Kind::Float, "NaN"),
            (Kind::Boolean, "yes"),
            (Kind::Timestamp, "2025-01-01T12:00:00"),
            (Kind::Link, "label"),
        ] {
            assert!(value(kind, raw).is_err());
        }
    }

    #[test]
    fn strict_csv_delimiters_and_record_numbers() {
        for delimiter in [",", ";", "\t"] {
            let source = Source {
                table: Uuid::nil(),
                revision: 1,
                delimiter: delimiter.into(),
                mapping: vec![],
                csv: format!("\u{feff}a{delimiter}b\r\n\r\n\"x\"\"x\nx\"{delimiter}\n\"bad"),
            };
            let mut rows = Records::new(&source).unwrap();
            assert_eq!(rows.headers().unwrap(), ["a", "b"]);
            assert_eq!(rows.read(1).unwrap().unwrap(), ["x\"x\nx", ""]);
            assert!(rows.read(2).unwrap_err().to_string().contains("record 2"));
        }
    }
}
