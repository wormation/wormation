use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::json;
use sqlx::types::Json;

use crate::{PgPool, Uuid, team};

use super::{
    Error, FilterClause, FilterCombinator, Filters, Result, Sort,
    catalog::{Lock, load, name},
    rows::saved_filter,
    set_timeouts, sort,
};

const VIEW_LIMIT: i64 = 50;
const FILTER_BYTES: usize = 16 * 1024;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct View {
    pub id: Uuid,
    pub name: String,
    pub filters: Json<Filters>,
    pub sort: Json<Vec<Sort>>,
}

pub enum ViewEdit {
    Create {
        name: String,
        filters: Filters,
        sort: Vec<Sort>,
    },
    Delete {
        id: Uuid,
    },
}

pub async fn list_views(pool: &PgPool, tenant: Uuid, table: Uuid) -> Result<Vec<View>> {
    let mut tx = pool.begin().await?;
    set_timeouts(&mut tx).await?;
    load(&mut tx, tenant, table, Lock::Read).await?;
    let views = sqlx::query_as(
        "SELECT id, name, filters, sort FROM internal_table_views
         WHERE tenant_id = $1 AND table_id = $2 ORDER BY lower(name), id",
    )
    .bind(tenant)
    .bind(table)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(views)
}

pub async fn edit_view(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    table: Uuid,
    edit: ViewEdit,
) -> Result<Option<View>> {
    let mut tx = pool.begin().await?;
    set_timeouts(&mut tx).await?;
    // Serialize the per-table limit and keep referenced columns stable during validation.
    let schema = load(&mut tx, tenant, table, Lock::Write).await?;
    let (action, id, view) = match edit {
        ViewEdit::Create {
            name: input,
            mut filters,
            sort,
        } => {
            let name = name(&input)?;
            sort::check(&sort, &schema)?;
            if serde_json::to_vec(&filters)
                .expect("filters serialize")
                .len()
                > FILTER_BYTES
            {
                return Err(Error::Limit(
                    "a saved view allows at most 16 KiB of filter data",
                ));
            }
            match &mut filters {
                Filters::Flat(filters) => {
                    if (filters.is_empty() && sort.is_empty())
                        || filters.len() > schema.columns.len()
                    {
                        return Err(Error::Invalid(
                            "provide a sort or at least one filter, and at most one filter per column".into(),
                        ));
                    }
                    let mut columns = BTreeSet::new();
                    for filter in filters {
                        if !columns.insert(filter.column) {
                            return Err(Error::Invalid(
                                "provide at most one filter per column".into(),
                            ));
                        }
                        *filter = saved_filter(filter, &schema)?;
                    }
                }
                Filters::Group(group) => {
                    *group = group.try_map(&mut |filter, path| {
                        saved_filter(filter, &schema)
                            .map_err(|error| Error::Invalid(format!("{path}: {error}")))
                    })?;
                    if group.combinator == FilterCombinator::And {
                        let mut columns = BTreeSet::new();
                        let flat = group
                            .children()
                            .iter()
                            .map(|clause| match clause {
                                FilterClause::Condition(filter)
                                    if columns.insert(filter.column) =>
                                {
                                    Some(filter.clone())
                                }
                                _ => None,
                            })
                            .collect::<Option<Vec<_>>>();
                        if let Some(flat) = flat {
                            filters = Filters::Flat(flat);
                        }
                    }
                }
            }
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM internal_table_views WHERE tenant_id = $1 AND table_id = $2",
            )
            .bind(tenant)
            .bind(table)
            .fetch_one(&mut *tx)
            .await?;
            if count >= VIEW_LIMIT {
                return Err(Error::Limit("a table can have at most 50 saved views"));
            }
            let view: View = sqlx::query_as(
                "INSERT INTO internal_table_views (tenant_id, table_id, name, filters, sort)
                 VALUES ($1, $2, $3, $4, $5) RETURNING id, name, filters, sort",
            )
            .bind(tenant)
            .bind(table)
            .bind(name)
            .bind(Json(filters))
            .bind(Json(sort))
            .fetch_one(&mut *tx)
            .await?;
            ("table.view.create", view.id, Some(view))
        }
        ViewEdit::Delete { id } => {
            sqlx::query_scalar::<_, Uuid>(
                "DELETE FROM internal_table_views WHERE tenant_id = $1 AND table_id = $2 AND id = $3
                 RETURNING id",
            )
            .bind(tenant)
            .bind(table)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Missing("saved view"))?;
            ("table.view.delete", id, None)
        }
    };
    team::audit(
        &mut *tx,
        tenant,
        actor,
        action,
        Some(table),
        &json!({"view_id": id}),
    )
    .await?;
    tx.commit().await?;
    Ok(view)
}
