use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::{AssertSqlSafe, Postgres, QueryBuilder, Transaction};

use super::{Column, Error, Kind, Result, Schema, catalog::column_sql};
use crate::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum IndexMode {
    None,
    Standard,
    Unique,
}

impl Kind {
    // Keep the index, query and bound operand expressions identical.
    // Only the original text kinds have literal, case-sensitive upsert keys.
    fn comparison(self, upsert: bool) -> (&'static str, &'static str) {
        match self {
            Self::Text | Self::Varchar if !upsert => ("lower(", ")"),
            Self::Email => ("lower(", " COLLATE \"C\")"),
            Self::Phone => ("translate(", ", ' ()-', '') COLLATE \"C\""),
            Self::Url | Self::ExternalId => ("", " COLLATE \"C\""),
            _ => ("", ""),
        }
    }

    fn hash_index(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Varchar | Self::Url | Self::ExternalId
        )
    }
}

impl Column {
    fn expression(&self) -> String {
        let (prefix, suffix) = self.kind.comparison(false);
        format!("{prefix}{}{suffix}", column_sql(self.id))
    }

    pub(super) fn equality(&self, query: &mut QueryBuilder<Postgres>, value: &str, upsert: bool) {
        let (prefix, suffix) = self.kind.comparison(upsert);
        query
            .push(prefix)
            .push(column_sql(self.id))
            .push(suffix)
            .push(" = ")
            .push(prefix)
            .push_bind(value)
            .push("::text::")
            .push(self.kind.cast())
            .push(suffix);
    }

    fn index_name(&self) -> String {
        format!("\"it_idx_{}\"", self.id.simple())
    }

    fn duplicate(&self) -> Error {
        Error::Duplicate(self.name.clone())
    }
}

pub(super) fn violation(schema: &Schema, error: &sqlx::Error) -> Option<Error> {
    let db = error.as_database_error()?;
    if !matches!(db.code().as_deref(), Some("23505" | "23P01")) {
        return None;
    }
    let id = db.constraint()?.strip_prefix("it_idx_")?.parse().ok()?;
    Some(schema.column(id).ok()?.duplicate())
}

pub(super) fn check_quota(schema: &Schema, replacing: Option<Uuid>) -> Result<()> {
    let count = schema
        .columns
        .iter()
        .filter(|c| c.index_mode != IndexMode::None && Some(c.id) != replacing)
        .count();
    if count + usize::from(replacing.is_some()) > 8 {
        return Err(Error::Limit("a table allows eight managed indexes"));
    }
    Ok(())
}

pub(super) async fn change(
    tx: &mut Transaction<'_, Postgres>,
    schema: &Schema,
    col: &Column,
    before: IndexMode,
    mode: IndexMode,
) -> Result<()> {
    let relation = &schema.relation;
    let name = col.index_name();
    let hash = col.kind.hash_index();
    if col.kind.is_collection() && mode == IndexMode::Unique {
        return Err(Error::Invalid(
            "collections do not support unique indexes".into(),
        ));
    }
    if matches!(col.kind, Kind::Link | Kind::Json) {
        return Err(Error::Invalid(
            "Link indexes are automatic and JSON indexes are unavailable".into(),
        ));
    }
    if before != IndexMode::None {
        let drop_sql = if hash && before == IndexMode::Unique {
            format!("ALTER TABLE {relation} DROP CONSTRAINT {name}")
        } else {
            let (namespace, _) = relation
                .rsplit_once('.')
                .expect("qualified tenant relation");
            format!("DROP INDEX {namespace}.{name}")
        };
        sqlx::query(AssertSqlSafe(drop_sql))
            .execute(&mut **tx)
            .await?;
    }
    let key = col.expression();
    let sql = match mode {
        IndexMode::None => return Ok(()),
        IndexMode::Standard if col.kind.is_collection() => {
            format!("CREATE INDEX {name} ON {relation} USING gin ({key})")
        }
        IndexMode::Unique if hash => format!(
            "ALTER TABLE {relation} ADD CONSTRAINT {name} EXCLUDE USING hash (({key}) WITH =)"
        ),
        IndexMode::Standard if hash => {
            format!("CREATE INDEX {name} ON {relation} USING hash (({key}))")
        }
        IndexMode::Unique => {
            format!("CREATE UNIQUE INDEX {name} ON {relation} (tenant_id,({key}))")
        }
        IndexMode::Standard if matches!(col.kind, Kind::Email | Kind::Phone) => {
            format!("CREATE INDEX {name} ON {relation} (tenant_id,({key}))")
        }
        IndexMode::Standard => {
            format!("CREATE INDEX {name} ON {relation} (tenant_id,{key},row_position,id)")
        }
    };
    sqlx::query(AssertSqlSafe(sql))
        .execute(&mut **tx)
        .await
        .map_err(|error| {
            if matches!(
                error
                    .as_database_error()
                    .and_then(|db| db.code())
                    .as_deref(),
                Some("23505" | "23P01")
            ) {
                col.duplicate()
            } else {
                error.into()
            }
        })?;
    Ok(())
}

/// Check the complete CSV column in PostgreSQL so collation, numeric precision
/// and host equality agree with the physical index, including across chunks.
pub async fn unique_conflicts(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    id: Uuid,
    values: &[String],
) -> Result<Vec<i64>> {
    let col = schema.column(id)?;
    let (prefix, suffix) = col.kind.comparison(false);
    let sql=format!("WITH incoming AS (
        SELECT ord, {prefix}raw::{}{suffix} AS k FROM unnest($1::text[]) WITH ORDINALITY AS v(raw,ord)
    ), numbered AS (
        SELECT ord,k,row_number() OVER(PARTITION BY k ORDER BY ord) AS occurrence FROM incoming
    ) SELECT ord FROM numbered WHERE occurrence>1 OR EXISTS (
        SELECT FROM {} WHERE tenant_id=$2 AND {}=numbered.k
    ) ORDER BY ord LIMIT 20",col.kind.cast(),schema.relation,col.expression());
    Ok(sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(values)
        .bind(tenant)
        .fetch_all(&mut **tx)
        .await?)
}
