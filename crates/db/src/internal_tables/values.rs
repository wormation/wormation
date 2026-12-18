use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Timelike, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Column, Error, FieldSettings, Result, settings};

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Kind {
    Int,
    Bigint,
    Float,
    Boolean,
    #[default]
    Varchar,
    Text,
    Json,
    Date,
    Datetime,
    Timestamp,
    Time,
    Money,
    Link,
    Rating,
    Color,
    SingleSelect,
}

impl Kind {
    pub fn is_text(self) -> bool {
        matches!(self, Self::Text | Self::Varchar)
    }

    pub(super) fn ordered(self) -> bool {
        matches!(
            self,
            Self::Int
                | Self::Rating
                | Self::Bigint
                | Self::Float
                | Self::Money
                | Self::Date
                | Self::Datetime
                | Self::Timestamp
                | Self::Time
        )
    }

    pub(super) fn sql_type(self, length: Option<i32>) -> String {
        match self {
            Self::Varchar => format!("varchar({})", length.unwrap_or(255)),
            _ => self.cast().into(),
        }
    }

    pub(super) fn cast(self) -> &'static str {
        match self {
            Self::Int | Self::Rating => "integer",
            Self::Bigint => "bigint",
            Self::Float => "double precision",
            Self::Boolean => "boolean",
            Self::Varchar | Self::Text | Self::Color | Self::SingleSelect => "text",
            Self::Json => "jsonb",
            Self::Date => "date",
            Self::Datetime => "timestamp without time zone",
            Self::Timestamp => "timestamp with time zone",
            Self::Time => "time without time zone",
            Self::Money => "numeric(19,4)",
            Self::Link => "uuid",
        }
    }

    pub(super) fn sql_value(self, identifier: &str) -> String {
        match self {
            Self::Bigint | Self::Money => format!("{identifier}::text"),
            Self::Timestamp => {
                format!("to_jsonb({identifier} AT TIME ZONE 'UTC') #>> '{{}}' || 'Z'")
            }
            _ => identifier.into(),
        }
    }
}

pub fn value(column: &Column, input: &Value) -> Result<String> {
    typed_value(column, input, false)
}

pub(super) fn filter_value(column: &Column, input: &Value) -> Result<String> {
    typed_value(column, input, true)
}

fn typed_value(column: &Column, input: &Value, filter: bool) -> Result<String> {
    let error = |reason: &str| Error::Invalid(format!("{}: {reason}", column.name));
    let string = || input.as_str().ok_or_else(|| error("expected a string"));
    let parse_temporal = |valid: bool, format: &str| {
        if valid {
            string().map(str::to_owned)
        } else {
            Err(error(format))
        }
    };
    match column.kind {
        Kind::Int => input
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .map(|value| value.to_string())
            .ok_or_else(|| error("expected a signed 32-bit integer")),
        Kind::Rating => {
            let max = if filter {
                10
            } else {
                i64::from(settings::rating_max(column.settings.as_ref()))
            };
            input
                .as_i64()
                .filter(|value| (1..=max).contains(value))
                .map(|value| value.to_string())
                .ok_or_else(|| error(&format!("expected a whole rating from 1 to {max}")))
        }
        Kind::Color => settings::normalize_color(string()?)
            .ok_or_else(|| error("expected a six-digit hex color (#RRGGBB)")),
        Kind::SingleSelect => {
            let key = string()?;
            let Some(FieldSettings::SingleSelect { options }) = &column.settings else {
                return Err(error("single-select options are unavailable"));
            };
            let option = options
                .iter()
                .find(|option| option.key == key)
                .ok_or_else(|| error("unknown single-select option key"))?;
            if !filter && option.archived {
                return Err(error(
                    "that option is archived; choose an active option or restore it",
                ));
            }
            Ok(key.into())
        }
        Kind::Bigint => string()?
            .parse::<i64>()
            .map(|value| value.to_string())
            .map_err(|_| error("expected a signed 64-bit decimal integer string")),
        Kind::Float => input
            .as_f64()
            .filter(|value| value.is_finite())
            .map(|value| value.to_string())
            .ok_or_else(|| error("expected a finite number")),
        Kind::Boolean => input
            .as_bool()
            .map(|value| value.to_string())
            .ok_or_else(|| error("expected true or false")),
        Kind::Varchar | Kind::Text => {
            let value = string()?;
            if value.contains('\0') {
                return Err(error("text cannot contain a NUL character"));
            }
            if column
                .length
                .is_some_and(|max| value.chars().count() > max as usize)
            {
                return Err(error("text exceeds the column's maximum length"));
            }
            Ok(value.into())
        }
        Kind::Json => {
            if contains_nul(input) {
                return Err(error("JSON text cannot contain a NUL character"));
            }
            Ok(input.to_string())
        }
        Kind::Date => {
            let value = string()?;
            parse_temporal(valid_date(value), "expected an ISO date (YYYY-MM-DD)")
        }
        Kind::Datetime => {
            let value = string()?;
            parse_temporal(
                value
                    .split_once('T')
                    .is_some_and(|(date, time)| valid_date(date) && valid_time(time))
                    && value.parse::<NaiveDateTime>().is_ok(),
                "expected a local ISO date and time with no offset",
            )
        }
        Kind::Timestamp => {
            let value = string()?;
            let parsed = DateTime::parse_from_rfc3339(value)
                .ok()
                .filter(|value| microsecond_precision(value.time()))
                .filter(|_| value.get(..10).is_some_and(valid_date))
                .ok_or_else(|| {
                    error("expected an RFC 3339 timestamp with an offset and microsecond precision")
                })?;
            Ok(parsed
                .with_timezone(&Utc)
                .to_rfc3339_opts(SecondsFormat::AutoSi, true))
        }
        Kind::Time => parse_temporal(
            valid_time(string()?),
            "expected a local time with no offset",
        ),
        Kind::Money => {
            let value = string()?;
            if !valid_money(value) {
                return Err(error(
                    "expected a decimal string with at most 15 integer and 4 fractional digits",
                ));
            }
            Ok(value.into())
        }
        Kind::Link => string()?
            .parse::<crate::Uuid>()
            .map(|id| id.to_string())
            .map_err(|_| error("expected a linked row ID")),
    }
}

fn valid_date(value: &str) -> bool {
    value.len() == 10
        && !value.starts_with("0000")
        && NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .is_ok_and(|date| date.format("%Y-%m-%d").to_string() == value)
}

fn valid_time(value: &str) -> bool {
    value.as_bytes().get(2) == Some(&b':')
        && value
            .split_once('.')
            .is_none_or(|(_, fraction)| fraction.len() <= 6)
        && (NaiveTime::parse_from_str(value, "%H:%M")
            .or_else(|_| NaiveTime::parse_from_str(value, "%H:%M:%S%.f")))
        .is_ok_and(microsecond_precision)
}

fn microsecond_precision(time: NaiveTime) -> bool {
    time.nanosecond() < 1_000_000_000 && time.nanosecond().is_multiple_of(1000)
}

fn valid_money(value: &str) -> bool {
    let value = value.strip_prefix(['-', '+']).unwrap_or(value);
    let (whole, digits) = value.split_once('.').unwrap_or((value, ""));
    !whole.is_empty()
        && whole.bytes().all(|byte| byte.is_ascii_digit())
        && whole.trim_start_matches('0').len() <= 15
        && digits.len() <= 4
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (!digits.is_empty() || !value.ends_with('.'))
}

fn contains_nul(value: &Value) -> bool {
    match value {
        Value::String(value) => value.contains('\0'),
        Value::Array(values) => values.iter().any(contains_nul),
        Value::Object(values) => values
            .iter()
            .any(|(key, value)| key.contains('\0') || contains_nul(value)),
        _ => false,
    }
}
