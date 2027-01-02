use serde_json::{Value, json};
use tonic::{Request, Response, Status};
use wormation_app::internal_tables as application;
use wormation_auth::Scope;
use wormation_db::{Uuid, internal_tables as store};

use super::{
    parse_id,
    pb::{self, table_service_server::TableService},
};
use crate::{AppState, auth};

pub struct TableApi(pub AppState);

fn import_source(input: Option<pb::TableImport>) -> Result<application::import::Source, Status> {
    let input = input.ok_or_else(|| Status::invalid_argument("Provide CSV input"))?;
    Ok(application::import::Source {
        table: parse_id(&input.table_id)?,
        revision: input.revision,
        csv: input.csv,
        delimiter: input.delimiter,
        mapping: input.mapping,
    })
}

fn status(error: store::Error) -> Status {
    match error {
        store::Error::Invalid(message) => Status::invalid_argument(message),
        store::Error::Missing(kind) => Status::not_found(format!("{kind} is unavailable")),
        store::Error::Conflict(message) => Status::failed_precondition(message),
        store::Error::TableNameConflict(message) => Status::already_exists(message),
        store::Error::Duplicate(_) => Status::already_exists(error.to_string()),
        store::Error::Limit(message) => Status::resource_exhausted(message),
        error => {
            tracing::error!(%error, "internal table operation failed");
            Status::internal("internal table operation failed")
        }
    }
}

fn optional_id(raw: &str) -> Result<Option<Uuid>, Status> {
    (!raw.is_empty()).then(|| parse_id(raw)).transpose()
}

fn invalid_index_mode() -> Status {
    Status::invalid_argument("choose None, Standard or Unique")
}

/// `None` means the client did not choose a mode.
fn index_mode(input: i32) -> Result<Option<store::IndexMode>, Status> {
    use pb::InternalIndexMode as Mode;
    match Mode::try_from(input) {
        Ok(Mode::Unspecified) => Ok(None),
        Ok(Mode::None) => Ok(Some(store::IndexMode::None)),
        Ok(Mode::Standard) => Ok(Some(store::IndexMode::Standard)),
        Ok(Mode::Unique) => Ok(Some(store::IndexMode::Unique)),
        Err(_) => Err(invalid_index_mode()),
    }
}

pub(super) fn kind(input: i32) -> Result<store::Kind, Status> {
    use pb::InternalColumnKind::*;
    Ok(match pb::InternalColumnKind::try_from(input) {
        Ok(Unspecified) => store::Kind::default(),
        Ok(Int) => store::Kind::Int,
        Ok(Bigint) => store::Kind::Bigint,
        Ok(Float) => store::Kind::Float,
        Ok(Boolean) => store::Kind::Boolean,
        Ok(Varchar) => store::Kind::Varchar,
        Ok(Text) => store::Kind::Text,
        Ok(Json) => store::Kind::Json,
        Ok(Date) => store::Kind::Date,
        Ok(Datetime) => store::Kind::Datetime,
        Ok(Timestamp) => store::Kind::Timestamp,
        Ok(Time) => store::Kind::Time,
        Ok(Money) => store::Kind::Money,
        Ok(Link) => store::Kind::Link,
        Ok(Rating) => store::Kind::Rating,
        Ok(Color) => store::Kind::Color,
        Ok(SingleSelect) => store::Kind::SingleSelect,
        Ok(MultiSelect) => store::Kind::MultiSelect,
        Ok(Tags) => store::Kind::Tags,
        Ok(Url) => store::Kind::Url,
        Ok(Email) => store::Kind::Email,
        Ok(Phone) => store::Kind::Phone,
        Ok(Uuid) => store::Kind::Uuid,
        Ok(ExternalId) => store::Kind::ExternalId,
        Ok(IpAddress) => store::Kind::IpAddress,
        Ok(Decimal) => store::Kind::Decimal,
        Ok(Percentage) => store::Kind::Percentage,
        Ok(Duration) => store::Kind::Duration,
        Err(_) => return Err(Status::invalid_argument("select a column type")),
    })
}

fn kind_pb(input: store::Kind) -> i32 {
    use store::Kind::*;
    match input {
        Int => pb::InternalColumnKind::Int,
        Bigint => pb::InternalColumnKind::Bigint,
        Float => pb::InternalColumnKind::Float,
        Boolean => pb::InternalColumnKind::Boolean,
        Varchar => pb::InternalColumnKind::Varchar,
        Text => pb::InternalColumnKind::Text,
        Json => pb::InternalColumnKind::Json,
        Date => pb::InternalColumnKind::Date,
        Datetime => pb::InternalColumnKind::Datetime,
        Timestamp => pb::InternalColumnKind::Timestamp,
        Time => pb::InternalColumnKind::Time,
        Money => pb::InternalColumnKind::Money,
        Link => pb::InternalColumnKind::Link,
        Rating => pb::InternalColumnKind::Rating,
        Color => pb::InternalColumnKind::Color,
        SingleSelect => pb::InternalColumnKind::SingleSelect,
        MultiSelect => pb::InternalColumnKind::MultiSelect,
        Tags => pb::InternalColumnKind::Tags,
        Url => pb::InternalColumnKind::Url,
        Email => pb::InternalColumnKind::Email,
        Phone => pb::InternalColumnKind::Phone,
        Uuid => pb::InternalColumnKind::Uuid,
        ExternalId => pb::InternalColumnKind::ExternalId,
        IpAddress => pb::InternalColumnKind::IpAddress,
        Decimal => pb::InternalColumnKind::Decimal,
        Percentage => pb::InternalColumnKind::Percentage,
        Duration => pb::InternalColumnKind::Duration,
    }
    .into()
}

fn table_pb(table: store::Table) -> pb::InternalTable {
    pb::InternalTable {
        id: table.id.to_string(),
        name: table.name,
        revision: table.revision,
        icon: table.icon,
        folder_id: table.folder_id.map(|id| id.to_string()),
    }
}

fn folder_pb(folder: store::Folder) -> pb::InternalTableFolder {
    pb::InternalTableFolder {
        id: folder.id.to_string(),
        parent_id: folder
            .parent_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        name: folder.name,
        path: folder.path,
        has_contents: folder.has_contents,
    }
}

fn schema_pb(schema: store::Schema) -> pb::InternalTableSchema {
    pb::InternalTableSchema {
        table: Some(table_pb(schema.table)),
        columns: schema
            .columns
            .into_iter()
            .map(|column| pb::InternalColumn {
                index_mode: match column.index_mode {
                    store::IndexMode::None => pb::InternalIndexMode::None,
                    store::IndexMode::Standard => pb::InternalIndexMode::Standard,
                    store::IndexMode::Unique => pb::InternalIndexMode::Unique,
                } as i32,
                id: column.id.to_string(),
                key: column.key,
                spec: Some(pb::InternalColumnSpec {
                    name: column.name,
                    kind: kind_pb(column.kind),
                    length: column.length,
                    target_table: column
                        .target_table
                        .map(|id| id.to_string())
                        .unwrap_or_default(),
                    label_column: column
                        .label_column
                        .map(|id| id.to_string())
                        .unwrap_or_default(),
                    settings: column.settings.map(settings_pb),
                }),
            })
            .collect(),
    }
}

fn settings(input: pb::InternalFieldSettings) -> Result<store::FieldSettings, Status> {
    use pb::internal_field_settings::Presentation::*;
    let multi = matches!(input.presentation, Some(MultiSelect(_)));
    Ok(match input.presentation {
        Some(Decimal(setting)) => store::FieldSettings::Decimal {
            precision: setting.precision.unwrap_or(19),
            scale: setting.scale.unwrap_or(4),
        },
        Some(Rating(setting)) => store::FieldSettings::Rating {
            max: setting.max.unwrap_or(5),
            glyph: match pb::InternalRatingGlyph::try_from(setting.glyph) {
                Ok(pb::InternalRatingGlyph::Unspecified | pb::InternalRatingGlyph::Star) => {
                    store::RatingGlyph::Star
                }
                Ok(pb::InternalRatingGlyph::Heart) => store::RatingGlyph::Heart,
                Ok(pb::InternalRatingGlyph::Circle) => store::RatingGlyph::Circle,
                Err(_) => return Err(Status::invalid_argument("select a rating glyph")),
            },
            color: setting.color,
        },
        Some(Checkbox(setting)) => store::FieldSettings::Checkbox {
            glyph: match pb::InternalCheckboxGlyph::try_from(setting.glyph) {
                Ok(pb::InternalCheckboxGlyph::Unspecified | pb::InternalCheckboxGlyph::Check) => {
                    store::CheckboxGlyph::Check
                }
                Ok(pb::InternalCheckboxGlyph::X) => store::CheckboxGlyph::X,
                Ok(pb::InternalCheckboxGlyph::Dot) => store::CheckboxGlyph::Dot,
                Err(_) => return Err(Status::invalid_argument("select a checkbox glyph")),
            },
            color: setting.color,
        },
        Some(Color(setting)) => store::FieldSettings::Color {
            swatches: setting
                .swatches
                .into_iter()
                .map(|swatch| store::ColorSwatch {
                    name: swatch.name,
                    color: swatch.color,
                })
                .collect(),
        },
        Some(SingleSelect(setting) | MultiSelect(setting)) => {
            let options = setting
                .options
                .into_iter()
                .map(|option| store::SelectOption {
                    key: option.key,
                    label: option.label,
                    color: option.color,
                    archived: option.archived,
                })
                .collect();
            if multi {
                store::FieldSettings::MultiSelect { options }
            } else {
                store::FieldSettings::SingleSelect { options }
            }
        }
        None => return Err(Status::invalid_argument("select a field settings type")),
    })
}

fn settings_pb(settings: store::FieldSettings) -> pb::InternalFieldSettings {
    use pb::internal_field_settings::Presentation;
    let multi = matches!(settings, store::FieldSettings::MultiSelect { .. });
    let presentation = match settings {
        store::FieldSettings::Decimal { precision, scale } => {
            Presentation::Decimal(pb::InternalDecimalSettings {
                precision: Some(precision),
                scale: Some(scale),
            })
        }
        store::FieldSettings::Rating { max, glyph, color } => {
            Presentation::Rating(pb::InternalRatingSettings {
                max: Some(max),
                glyph: match glyph {
                    store::RatingGlyph::Star => pb::InternalRatingGlyph::Star,
                    store::RatingGlyph::Heart => pb::InternalRatingGlyph::Heart,
                    store::RatingGlyph::Circle => pb::InternalRatingGlyph::Circle,
                }
                .into(),
                color,
            })
        }
        store::FieldSettings::Checkbox { glyph, color } => {
            Presentation::Checkbox(pb::InternalCheckboxSettings {
                glyph: match glyph {
                    store::CheckboxGlyph::Check => pb::InternalCheckboxGlyph::Check,
                    store::CheckboxGlyph::X => pb::InternalCheckboxGlyph::X,
                    store::CheckboxGlyph::Dot => pb::InternalCheckboxGlyph::Dot,
                }
                .into(),
                color,
            })
        }
        store::FieldSettings::Color { swatches } => {
            Presentation::Color(pb::InternalColorSettings {
                swatches: swatches
                    .into_iter()
                    .map(|swatch| pb::InternalColorSwatch {
                        name: swatch.name,
                        color: swatch.color,
                    })
                    .collect(),
            })
        }
        store::FieldSettings::SingleSelect { options }
        | store::FieldSettings::MultiSelect { options } => {
            let setting = pb::InternalSingleSelectSettings {
                options: options
                    .into_iter()
                    .map(|option| pb::InternalSelectOption {
                        key: option.key,
                        label: option.label,
                        color: option.color,
                        archived: option.archived,
                    })
                    .collect(),
            };
            if multi {
                Presentation::MultiSelect(setting)
            } else {
                Presentation::SingleSelect(setting)
            }
        }
    };
    pb::InternalFieldSettings {
        presentation: Some(presentation),
    }
}

fn row_pb(row: application::Row) -> pb::InternalRow {
    pb::InternalRow {
        id: row.data.id.to_string(),
        revision: row.data.revision,
        values_json: row
            .data
            .values
            .0
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
        link_labels: row
            .link_labels
            .into_iter()
            .map(|(id, label)| (id.to_string(), label))
            .collect(),
    }
}

fn value(raw: &str, column: &str) -> Result<Value, Status> {
    serde_json::from_str(raw)
        .map_err(|_| Status::invalid_argument(format!("column {column}: invalid JSON value")))
}

fn filter(input: pb::InternalRowFilter) -> Result<store::Filter, Status> {
    use pb::InternalFilterOperator::*;
    let operator = match pb::InternalFilterOperator::try_from(input.operator) {
        Ok(Empty) => store::FilterOperator::Empty,
        Ok(NotEmpty) => store::FilterOperator::NotEmpty,
        Ok(IsTrue) => store::FilterOperator::IsTrue,
        Ok(IsFalse) => store::FilterOperator::IsFalse,
        Ok(Equal) => store::FilterOperator::Equal,
        Ok(Contains) => store::FilterOperator::Contains,
        Ok(Less) => store::FilterOperator::Less,
        Ok(Greater) => store::FilterOperator::Greater,
        Ok(Range) => store::FilterOperator::Range,
        Ok(StartsWith) => store::FilterOperator::StartsWith,
        Ok(EndsWith) => store::FilterOperator::EndsWith,
        Ok(ContainsAny) => store::FilterOperator::ContainsAny,
        Ok(ContainsAll) => store::FilterOperator::ContainsAll,
        Ok(ContainsNone) => store::FilterOperator::ContainsNone,
        Ok(NotEqual) => store::FilterOperator::NotEqual,
        Ok(NotContains) => store::FilterOperator::NotContains,
        Ok(NotStartsWith) => store::FilterOperator::NotStartsWith,
        Ok(NotEndsWith) => store::FilterOperator::NotEndsWith,
        _ => return Err(Status::invalid_argument("select a filter operator")),
    };
    Ok(store::Filter {
        column: parse_id(&input.column_id)?,
        operator,
        value: match operator {
            store::FilterOperator::Empty
            | store::FilterOperator::NotEmpty
            | store::FilterOperator::IsTrue
            | store::FilterOperator::IsFalse => Value::Null,
            _ => value(&input.value_json, &input.column_id)?,
        },
        upper: if operator == store::FilterOperator::Range {
            value(&input.upper_json, &input.column_id)?
        } else {
            Value::Null
        },
    })
}

fn sort(input: Vec<pb::InternalRowSort>) -> Result<Vec<store::Sort>, Status> {
    input
        .into_iter()
        .map(|level| {
            Ok(store::Sort {
                column: parse_id(&level.column_id)?,
                direction: match pb::InternalSortDirection::try_from(level.direction) {
                    Ok(pb::InternalSortDirection::Ascending) => store::SortDirection::Ascending,
                    Ok(pb::InternalSortDirection::Descending) => store::SortDirection::Descending,
                    _ => return Err(Status::invalid_argument("select a sort direction")),
                },
            })
        })
        .collect::<Result<Vec<_>, Status>>()
        .map_err(|error| Status::invalid_argument(format!("sort: {}", error.message())))
}

fn sort_pb(sort: store::Sort) -> pb::InternalRowSort {
    pb::InternalRowSort {
        column_id: sort.column.to_string(),
        direction: match sort.direction {
            store::SortDirection::Ascending => pb::InternalSortDirection::Ascending,
            store::SortDirection::Descending => pb::InternalSortDirection::Descending,
        }
        .into(),
    }
}

fn filter_pb(filter: store::Filter) -> pb::InternalRowFilter {
    use store::FilterOperator::*;
    let operator = match filter.operator {
        Empty => pb::InternalFilterOperator::Empty,
        NotEmpty => pb::InternalFilterOperator::NotEmpty,
        IsTrue => pb::InternalFilterOperator::IsTrue,
        IsFalse => pb::InternalFilterOperator::IsFalse,
        Equal => pb::InternalFilterOperator::Equal,
        Contains => pb::InternalFilterOperator::Contains,
        Less => pb::InternalFilterOperator::Less,
        Greater => pb::InternalFilterOperator::Greater,
        Range => pb::InternalFilterOperator::Range,
        StartsWith => pb::InternalFilterOperator::StartsWith,
        EndsWith => pb::InternalFilterOperator::EndsWith,
        ContainsAny => pb::InternalFilterOperator::ContainsAny,
        ContainsAll => pb::InternalFilterOperator::ContainsAll,
        ContainsNone => pb::InternalFilterOperator::ContainsNone,
        NotEqual => pb::InternalFilterOperator::NotEqual,
        NotContains => pb::InternalFilterOperator::NotContains,
        NotStartsWith => pb::InternalFilterOperator::NotStartsWith,
        NotEndsWith => pb::InternalFilterOperator::NotEndsWith,
    };
    pb::InternalRowFilter {
        column_id: filter.column.to_string(),
        operator: operator.into(),
        value_json: if filter.operator.takes_value() {
            filter.value.to_string()
        } else {
            String::new()
        },
        upper_json: if filter.operator == Range {
            filter.upper.to_string()
        } else {
            String::new()
        },
    }
}

fn group_pb(group: &store::FilterGroup<store::Filter>) -> pb::InternalRowFilterGroup {
    use pb::internal_row_filter_clause::Clause;
    pb::InternalRowFilterGroup {
        combinator: match group.combinator {
            store::FilterCombinator::And => pb::InternalFilterCombinator::And,
            store::FilterCombinator::Or => pb::InternalFilterCombinator::Or,
        }
        .into(),
        children: group
            .children()
            .iter()
            .map(|child| pb::InternalRowFilterClause {
                clause: Some(match child {
                    store::FilterClause::Condition(condition) => {
                        Clause::Condition(filter_pb(condition.clone()))
                    }
                    store::FilterClause::Group(group) => Clause::Group(group_pb(group)),
                }),
            })
            .collect(),
    }
}

fn grouped(input: Option<pb::InternalRowFilterGroup>) -> Result<store::Filters, Status> {
    fn decode(
        input: pb::InternalRowFilterGroup,
        path: &str,
        depth: usize,
        groups: &mut usize,
        conditions: &mut usize,
    ) -> Result<Value, Status> {
        use pb::internal_row_filter_clause::Clause;
        *groups += 1;
        if depth > 4 || *groups > 16 {
            return Err(Status::invalid_argument(format!(
                "{path}: use at most 16 groups and four group levels"
            )));
        }
        let combinator = match pb::InternalFilterCombinator::try_from(input.combinator) {
            Ok(pb::InternalFilterCombinator::And) => "and",
            Ok(pb::InternalFilterCombinator::Or) => "or",
            _ => {
                return Err(Status::invalid_argument(format!(
                    "{path}: choose a combinator"
                )));
            }
        };
        let children = input
            .children
            .into_iter()
            .enumerate()
            .map(|(index, entry)| {
                let path = format!("{path}.{}", index + 1);
                match entry.clause {
                    Some(Clause::Group(group)) => {
                        decode(group, &path, depth + 1, groups, conditions)
                    }
                    Some(Clause::Condition(condition)) => {
                        *conditions += 1;
                        if *conditions > 64 {
                            return Err(Status::invalid_argument(format!(
                                "{path}: use at most 64 conditions"
                            )));
                        }
                        filter(condition)
                            .map(|filter| json!(filter))
                            .map_err(|error| {
                                Status::invalid_argument(format!("{path}: {}", error.message()))
                            })
                    }
                    None => Err(Status::invalid_argument(format!(
                        "{path}: choose a group or condition"
                    ))),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!({ "combinator": combinator, "children": children }))
    }
    let input = input.ok_or_else(|| Status::invalid_argument("provide a filter group"))?;
    let value = decode(input, "filters", 1, &mut 0, &mut 0)?;
    serde_json::from_value(value).map_err(|error| Status::invalid_argument(error.to_string()))
}

fn view_pb(view: store::View) -> pb::InternalTableView {
    let (filters, filter_group) = match view.filters.0 {
        store::Filters::Flat(filters) => (filters.into_iter().map(filter_pb).collect(), None),
        store::Filters::Group(group) => (Vec::new(), Some(group_pb(&group))),
    };
    pb::InternalTableView {
        id: view.id.to_string(),
        name: view.name,
        filters,
        filter_group,
        sort: view.sort.0.into_iter().map(sort_pb).collect(),
    }
}

fn cells(input: pb::InternalCellPatch) -> Result<store::CellPatch, Status> {
    Ok(store::CellPatch {
        values: input
            .values_json
            .into_iter()
            .map(|(column, raw)| Ok((parse_id(&column)?, value(&raw, &column)?)))
            .collect::<Result<_, Status>>()?,
        clear: input
            .clear
            .iter()
            .map(|id| parse_id(id))
            .collect::<Result<_, _>>()?,
    })
}

#[tonic::async_trait]
impl TableService for TableApi {
    type ExportTableRowsStream =
        tokio_stream::wrappers::ReceiverStream<Result<pb::ExportTableRowsResponse, Status>>;

    async fn export_table_rows(
        &self,
        req: Request<pb::ExportTableRowsRequest>,
    ) -> Result<Response<Self::ExportTableRowsStream>, Status> {
        use application::export;
        use pb::TableExportScope;
        let tenant = auth::require_scope(&req, Scope::TablesRead)?.tenant_id;
        let input = req.into_inner();
        let scope = match input.scope() {
            TableExportScope::CurrentView => export::Scope::CurrentView,
            TableExportScope::EntireTable => export::Scope::EntireTable,
            TableExportScope::Unspecified => {
                return Err(Status::invalid_argument("choose an export scope"));
            }
        };
        let filters = match input.filter_group {
            Some(group) if input.filters.is_empty() => grouped(Some(group))?,
            Some(_) => return Err(Status::invalid_argument("choose flat or grouped filters")),
            None => store::Filters::Flat(
                input
                    .filters
                    .into_iter()
                    .map(filter)
                    .collect::<Result<_, _>>()?,
            ),
        };
        let request = export::Request {
            table_id: parse_id(&input.table_id)?,
            revision: input.revision,
            scope,
            filters,
            sort: sort(input.sort)?,
            delimiter: input.delimiter,
            raw_text: input.raw_text,
            cursor: None,
        };
        let pool = self.0.pool.clone();
        // One slot for data, one reserved for the totals or terminal error,
        // even when backpressure stalls the last chunk until the deadline.
        let (sender, receiver) = tokio::sync::mpsc::channel(2);
        tokio::spawn(async move {
            let Ok(terminal) = sender.reserve().await else {
                return;
            };
            let output = &sender;
            let stream = export::stream(&pool, tenant, &request, |data, rows| async move {
                output
                    .send(Ok(pb::ExportTableRowsResponse {
                        data,
                        rows,
                        total_bytes: None,
                    }))
                    .await
                    .map_err(|_| store::Error::Conflict("export cancelled".into()))
            });
            let result = tokio::select! {
                _ = sender.closed() => return,
                _ = tokio::time::sleep(std::time::Duration::from_secs(300)) =>
                    Err(Status::deadline_exceeded("export timed out; filter the rows and try again")),
                result = stream => result.map(|totals| pb::ExportTableRowsResponse {
                    data: Vec::new(), rows: totals.rows, total_bytes: Some(totals.bytes),
                }).map_err(status),
            };
            terminal.send(result);
        });
        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
            receiver,
        )))
    }

    async fn preview_table_import(
        &self,
        req: Request<pb::PreviewTableImportRequest>,
    ) -> Result<Response<pb::PreviewTableImportResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::TablesWrite)?.tenant_id;
        let source = import_source(req.into_inner().source)?;
        let preview = application::import::preview(&self.0.pool, tenant, &source)
            .await
            .map_err(status)?;
        Ok(Response::new(pb::PreviewTableImportResponse {
            headers: preview.headers,
            suggestions: preview.suggestions,
            samples: preview
                .samples
                .into_iter()
                .map(|cells| pb::TableImportSample { cells })
                .collect(),
            count: preview.count,
            errors: preview.errors,
            truncated: preview.truncated,
        }))
    }

    async fn import_table_rows(
        &self,
        req: Request<pb::ImportTableRowsRequest>,
    ) -> Result<Response<pb::ImportTableRowsResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::TablesWrite)?.clone();
        let source = import_source(req.into_inner().source)?;
        let count = application::import::commit(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            &source,
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::ImportTableRowsResponse { count }))
    }

    async fn list_tables(
        &self,
        req: Request<pb::ListTablesRequest>,
    ) -> Result<Response<pb::ListTablesResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::TablesRead)?.tenant_id;
        let input = req.into_inner();
        let (tables, folders) = if input.include_folders {
            let directory = application::directory(&self.0.pool, tenant, &input.search)
                .await
                .map_err(status)?;
            (directory.tables, directory.folders)
        } else {
            let tables = store::tables(&self.0.pool, tenant, &input.search)
                .await
                .map_err(status)?;
            (tables, Vec::new())
        };
        Ok(Response::new(pb::ListTablesResponse {
            tables: tables.into_iter().map(table_pb).collect(),
            folders: folders.into_iter().map(folder_pb).collect(),
            icon_choices: store::TABLE_ICONS
                .iter()
                .map(|icon| (*icon).to_owned())
                .collect(),
        }))
    }

    async fn list_table_icon_choices(
        &self,
        req: Request<pb::ListTableIconChoicesRequest>,
    ) -> Result<Response<pb::ListTableIconChoicesResponse>, Status> {
        auth::require_scope(&req, Scope::TablesRead)?;
        Ok(Response::new(pb::ListTableIconChoicesResponse {
            icon_choices: wormation_db::resource_icons::choices().to_vec(),
        }))
    }

    async fn get_table(
        &self,
        req: Request<pb::GetTableRequest>,
    ) -> Result<Response<pb::GetTableResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::TablesRead)?.tenant_id;
        let row = store::schema(&self.0.pool, tenant, parse_id(&req.get_ref().table_id)?)
            .await
            .map_err(status)?;
        Ok(Response::new(pb::GetTableResponse {
            schema: Some(schema_pb(row)),
        }))
    }

    async fn edit_table(
        &self,
        req: Request<pb::EditTableRequest>,
    ) -> Result<Response<pb::EditTableResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::TablesManage)?.clone();
        let input = req.into_inner();
        use pb::edit_table_request::Change::*;
        let mode = index_mode(input.index_mode)?;
        if mode.is_some() && !matches!(input.change, Some(AddColumn(_) | UpdateColumn(_))) {
            return Err(Status::invalid_argument(
                "set index_mode only when adding or updating a column",
            ));
        }
        let change = match input.change {
            Some(CreateName(name)) => store::SchemaEdit::CreateTable {
                name,
                folder_id: None,
            },
            Some(CreateTable(table)) => store::SchemaEdit::CreateTableWithIcon {
                name: table.name,
                icon: table.icon,
                folder_id: table.folder_id.as_deref().map(parse_id).transpose()?,
            },
            Some(RenameName(name)) => store::SchemaEdit::RenameTable { name },
            Some(UpdateTable(table)) => {
                use pb::update_internal_table::IconChange;
                let icon = match table.icon_change {
                    Some(IconChange::SetIcon(id)) => Some(store::IconEdit::Set { id }),
                    Some(IconChange::ClearIcon(true)) => Some(store::IconEdit::Clear),
                    Some(IconChange::ClearIcon(false)) | None => None,
                };
                store::SchemaEdit::UpdateTable {
                    name: table.name,
                    icon,
                }
            }
            Some(DeleteTable(true)) => store::SchemaEdit::DeleteTable,
            Some(AddColumn(spec)) => store::SchemaEdit::AddColumn {
                column: store::ColumnSpec {
                    name: spec.name,
                    kind: kind(spec.kind)?,
                    length: spec.length,
                    target_table: optional_id(&spec.target_table)?,
                    label_column: optional_id(&spec.label_column)?,
                    settings: spec.settings.map(settings).transpose()?,
                },
                index_mode: mode,
            },
            Some(RenameColumn(column)) => store::SchemaEdit::RenameColumn {
                column_id: parse_id(&column.id)?,
                name: column.name,
            },
            Some(UpdateColumn(column)) => store::SchemaEdit::UpdateColumn {
                column_id: parse_id(&column.id)?,
                name: column.name,
                // Older clients may echo an empty wrapper for an unknown oneof.
                settings: column
                    .settings
                    .filter(|s| s.presentation.is_some())
                    .map(settings)
                    .transpose()?,
                index_mode: mode,
            },
            Some(SetColumnIndex(change)) => store::SchemaEdit::SetColumnIndex {
                column_id: parse_id(&change.column_id)?,
                mode: index_mode(change.mode)?.ok_or_else(invalid_index_mode)?,
            },
            Some(DeleteColumnId(id)) => store::SchemaEdit::DeleteColumn {
                column_id: parse_id(&id)?,
            },
            _ => return Err(Status::invalid_argument("select a table schema change")),
        };
        let schema = store::update_schema(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            optional_id(&input.table_id)?,
            input.revision,
            change,
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::EditTableResponse {
            schema: schema.map(schema_pb),
        }))
    }

    async fn save_table_folder(
        &self,
        req: Request<pb::SaveTableFolderRequest>,
    ) -> Result<Response<pb::SaveTableFolderResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::TablesManage)?;
        let input = req.get_ref();
        let folder = application::save_folder(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            optional_id(&input.folder_id)?,
            optional_id(&input.parent_id)?,
            input.name.as_deref(),
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::SaveTableFolderResponse {
            folder: Some(folder_pb(folder)),
        }))
    }

    async fn delete_table_folder(
        &self,
        req: Request<pb::DeleteTableFolderRequest>,
    ) -> Result<Response<pb::DeleteTableFolderResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::TablesManage)?;
        application::delete_folder(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            parse_id(&req.get_ref().folder_id)?,
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::DeleteTableFolderResponse {}))
    }

    async fn move_table(
        &self,
        req: Request<pb::MoveTableRequest>,
    ) -> Result<Response<pb::MoveTableResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::TablesManage)?;
        let input = req.get_ref();
        let table = application::move_table(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            parse_id(&input.table_id)?,
            optional_id(&input.folder_id)?,
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::MoveTableResponse {
            table: Some(table_pb(table)),
        }))
    }

    async fn list_rows(
        &self,
        req: Request<pb::ListRowsRequest>,
    ) -> Result<Response<pb::ListRowsResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::TablesRead)?.tenant_id;
        let input = req.into_inner();
        let page = application::list(
            &self.0.pool,
            tenant,
            parse_id(&input.table_id)?,
            &store::RowQuery {
                limit: (input.limit > 0).then_some(input.limit as usize),
                cursor: (!input.cursor.is_empty()).then_some(input.cursor),
                filters: store::Filters::Flat(
                    input
                        .filters
                        .into_iter()
                        .map(filter)
                        .collect::<Result<_, _>>()?,
                ),
                search: (!input.search.is_empty()).then_some(input.search),
                label_column: optional_id(&input.label_column)?,
                sort: sort(input.sort)?,
            },
            store::PAGE_BYTES,
            true,
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::ListRowsResponse {
            rows: page.rows.into_iter().map(row_pb).collect(),
            has_more: page.has_more,
            next_cursor: page.next_cursor.unwrap_or_default(),
        }))
    }

    async fn list_rows_with_filter_group(
        &self,
        req: Request<pb::ListRowsWithFilterGroupRequest>,
    ) -> Result<Response<pb::ListRowsWithFilterGroupResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::TablesRead)?.tenant_id;
        let input = req.into_inner();
        let page = application::list(
            &self.0.pool,
            tenant,
            parse_id(&input.table_id)?,
            &store::RowQuery {
                limit: (input.limit > 0).then_some(input.limit as usize),
                cursor: (!input.cursor.is_empty()).then_some(input.cursor),
                filters: grouped(input.filter_group)?,
                search: (!input.search.is_empty()).then_some(input.search),
                label_column: optional_id(&input.label_column)?,
                sort: sort(input.sort)?,
            },
            store::PAGE_BYTES,
            true,
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::ListRowsWithFilterGroupResponse {
            rows: page.rows.into_iter().map(row_pb).collect(),
            has_more: page.has_more,
            next_cursor: page.next_cursor.unwrap_or_default(),
        }))
    }

    async fn get_row(
        &self,
        req: Request<pb::GetRowRequest>,
    ) -> Result<Response<pb::GetRowResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::TablesRead)?.tenant_id;
        let input = req.into_inner();
        let row = application::get(
            &self.0.pool,
            tenant,
            parse_id(&input.table_id)?,
            parse_id(&input.row_id)?,
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::GetRowResponse {
            row: Some(row_pb(row)),
        }))
    }

    async fn edit_row(
        &self,
        req: Request<pb::EditRowRequest>,
    ) -> Result<Response<pb::EditRowResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::TablesWrite)?.clone();
        let input = req.into_inner();
        use pb::edit_row_request::Change::*;
        let change = match input.change {
            Some(Create(patch)) if input.row_id.is_empty() && input.revision.is_none() => {
                store::RowEdit::Create {
                    cells: cells(patch)?,
                }
            }
            Some(Update(patch)) => store::RowEdit::Update {
                id: parse_id(&input.row_id)?,
                revision: input.revision,
                cells: cells(patch)?,
            },
            Some(Delete(true)) => store::RowEdit::Delete {
                id: parse_id(&input.row_id)?,
                revision: input.revision,
            },
            _ => return Err(Status::invalid_argument("select a valid row change")),
        };
        let row = application::edit(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            parse_id(&input.table_id)?,
            change,
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::EditRowResponse {
            row: Some(row_pb(row)),
        }))
    }

    async fn list_views(
        &self,
        req: Request<pb::ListViewsRequest>,
    ) -> Result<Response<pb::ListViewsResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::TablesRead)?.tenant_id;
        let views = store::list_views(&self.0.pool, tenant, parse_id(&req.get_ref().table_id)?)
            .await
            .map_err(status)?;
        Ok(Response::new(pb::ListViewsResponse {
            views: views
                .into_iter()
                .filter(|view| matches!(view.filters.0, store::Filters::Flat(_)))
                .map(view_pb)
                .collect(),
        }))
    }

    async fn list_filter_views(
        &self,
        req: Request<pb::ListFilterViewsRequest>,
    ) -> Result<Response<pb::ListFilterViewsResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::TablesRead)?.tenant_id;
        let views = store::list_views(&self.0.pool, tenant, parse_id(&req.get_ref().table_id)?)
            .await
            .map_err(status)?;
        Ok(Response::new(pb::ListFilterViewsResponse {
            views: views.into_iter().map(view_pb).collect(),
        }))
    }

    async fn create_filter_view(
        &self,
        req: Request<pb::CreateFilterViewRequest>,
    ) -> Result<Response<pb::CreateFilterViewResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::TablesWrite)?.clone();
        let input = req.into_inner();
        let view = store::edit_view(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            parse_id(&input.table_id)?,
            store::ViewEdit::Create {
                name: input.name,
                filters: grouped(input.filter_group)?,
                sort: sort(input.sort)?,
            },
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::CreateFilterViewResponse {
            view: view.map(view_pb),
        }))
    }

    async fn edit_view(
        &self,
        req: Request<pb::EditViewRequest>,
    ) -> Result<Response<pb::EditViewResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::TablesWrite)?.clone();
        let input = req.into_inner();
        use pb::edit_view_request::Change::*;
        let edit = match input.change {
            Some(Create(view)) => store::ViewEdit::Create {
                name: view.name,
                filters: store::Filters::Flat(
                    view.filters
                        .into_iter()
                        .map(filter)
                        .collect::<Result<_, _>>()?,
                ),
                sort: sort(view.sort)?,
            },
            Some(DeleteViewId(id)) => store::ViewEdit::Delete { id: parse_id(&id)? },
            None => return Err(Status::invalid_argument("select a saved view change")),
        };
        let view = store::edit_view(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            parse_id(&input.table_id)?,
            edit,
        )
        .await
        .map_err(status)?;
        Ok(Response::new(pb::EditViewResponse {
            view: view.map(view_pb),
        }))
    }
}
