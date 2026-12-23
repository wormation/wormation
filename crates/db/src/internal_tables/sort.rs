use std::collections::BTreeSet;

use sqlx::{Postgres, QueryBuilder};

use super::{
    Column, Error, FieldSettings, Kind, Result, Schema, Sort, SortDirection, catalog::column_sql,
};

const LEVEL_LIMIT: usize = 3;
// Bounds the cursor: a text cell can hold almost 64 KiB.
const TEXT_PREFIX: usize = 256;

/// One validated ORDER BY level. Empty cells sort last in both directions.
pub(super) struct Level<'a> {
    column: &'a Column,
    descending: bool,
}

pub(super) fn check<'a>(sort: &[Sort], schema: &'a Schema) -> Result<Vec<Level<'a>>> {
    if sort.len() > LEVEL_LIMIT {
        return Err(Error::Invalid("sort by at most three columns".into()));
    }
    let mut seen = BTreeSet::new();
    sort.iter()
        .enumerate()
        .map(|(index, level)| {
            let at = |error: String| Error::Invalid(format!("sort.{}: {error}", index + 1));
            let column = schema
                .column(level.column)
                .map_err(|error| at(error.to_string()))?;
            if !column.kind.sortable() {
                return Err(at(format!("{}: this type cannot be sorted", column.name)));
            }
            if !seen.insert(column.id) {
                return Err(at(format!("{}: use each column once", column.name)));
            }
            Ok(Level {
                column,
                descending: level.direction == SortDirection::Descending,
            })
        })
        .collect()
}

impl Kind {
    fn sortable(self) -> bool {
        !self.is_collection() && !matches!(self, Self::Json | Self::Color | Self::Link)
    }

    fn alphabetical(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Varchar | Self::Url | Self::Email | Self::Phone | Self::ExternalId
        )
    }
}

impl Level<'_> {
    fn push_key(&self, query: &mut QueryBuilder<Postgres>) {
        let name = column_sql(self.column.id);
        if self.column.kind.alphabetical() {
            query.push(format!(
                "left(lower({name}), {TEXT_PREFIX}) COLLATE \"und-x-icu\""
            ));
        } else if let Some(FieldSettings::SingleSelect { options }) = &self.column.settings {
            let keys: Vec<_> = options.iter().map(|option| option.key.clone()).collect();
            query
                .push("array_position(")
                .push_bind(keys)
                .push(format!("::text[], {name})"));
        } else {
            query.push(name);
        }
    }

    fn push_value(&self, query: &mut QueryBuilder<Postgres>, value: &str) {
        query.push_bind(value.to_owned()).push("::text");
        if self.column.kind == Kind::SingleSelect {
            query.push("::integer");
        } else if !self.column.kind.alphabetical() {
            query.push("::").push(self.column.kind.cast());
        }
    }
}

/// Selects the comparison values so a cursor can continue after any fetched row.
pub(super) fn select_keys(query: &mut QueryBuilder<Postgres>, levels: &[Level]) {
    if levels.is_empty() {
        return;
    }
    query.push(", ARRAY[");
    for (index, level) in levels.iter().enumerate() {
        if index != 0 {
            query.push(", ");
        }
        query.push("(");
        level.push_key(query);
        query.push(")::text");
    }
    query.push("] AS sort_keys");
}

/// Matches rows after the cursor. `levels` and `keys` have the same length.
pub(super) fn push_after(
    query: &mut QueryBuilder<Postgres>,
    levels: &[Level],
    keys: &[Option<String>],
    after: (i64, uuid::Uuid),
) {
    let (Some((level, levels)), Some((key, keys))) = (levels.split_first(), keys.split_first())
    else {
        query
            .push("(row_position, id) > (")
            .push_bind(after.0)
            .push(", ")
            .push_bind(after.1)
            .push(")");
        return;
    };
    query.push("(");
    level.push_key(query);
    let Some(key) = key else {
        query.push(" IS NULL AND ");
        push_after(query, levels, keys, after);
        query.push(")");
        return;
    };
    query.push(if level.descending { " < " } else { " > " });
    level.push_value(query, key);
    query.push(" OR ");
    level.push_key(query);
    query.push(" IS NULL OR (");
    level.push_key(query);
    query.push(" = ");
    level.push_value(query, key);
    query.push(" AND ");
    push_after(query, levels, keys, after);
    query.push("))");
}

pub(super) fn push_order(query: &mut QueryBuilder<Postgres>, levels: &[Level]) {
    query.push(" ORDER BY ");
    for level in levels {
        level.push_key(query);
        query.push(if level.descending {
            " DESC NULLS LAST, "
        } else {
            " ASC NULLS LAST, "
        });
    }
    query.push("row_position, id");
}
