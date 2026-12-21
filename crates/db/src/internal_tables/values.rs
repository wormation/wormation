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
    Url,
    Email,
    Phone,
    Uuid,
    ExternalId,
    IpAddress,
    Decimal,
    Percentage,
    Duration,
    MultiSelect,
    Tags,
}

impl Kind {
    pub fn is_collection(self) -> bool {
        matches!(self, Self::MultiSelect | Self::Tags)
    }

    /// Only for a standalone expression clock. Supplied values always go
    /// through `validate_temporal` unchanged, including explicit offsets.
    pub fn clock_value(self, instant: DateTime<Utc>, zone: wormation_expr::Tz) -> Option<Value> {
        let now = wormation_expr::clock_instant(instant);
        let local = now.with_timezone(&zone);
        let text = match self {
            Self::Timestamp => now.to_rfc3339(),
            Self::Datetime => local.format("%FT%T%.f").to_string(),
            Self::Date => local.date_naive().to_string(),
            Self::Time => local.format("%T%.f").to_string(),
            _ => return None,
        };
        Some(Value::String(text))
    }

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
                | Self::Decimal
                | Self::Percentage
                | Self::Duration
                | Self::Date
                | Self::Datetime
                | Self::Timestamp
                | Self::Time
        )
    }

    pub(super) fn definition(
        self,
        length: Option<i32>,
        column: &str,
        settings: Option<&FieldSettings>,
    ) -> String {
        match self {
            Self::Decimal => {
                let Some(FieldSettings::Decimal { precision, scale }) = settings else {
                    unreachable!("validated decimal settings")
                };
                format!("numeric({precision},{scale})")
            }
            Self::Duration => format!("bigint CHECK ({column} >= 0)"),
            Self::MultiSelect | Self::Tags => format!(
                "text[] COLLATE \"C\" CHECK (cardinality({column}) <= 100 AND array_ndims({column}) <= 1 AND array_position({column}, NULL) IS NULL)"
            ),
            Self::Url | Self::ExternalId => format!("text CHECK (octet_length({column}) <= 8192)"),
            Self::Varchar => format!("varchar({})", length.unwrap_or(255)),
            _ => self.cast().into(),
        }
    }

    pub(super) fn cast(self) -> &'static str {
        match self {
            Self::Int | Self::Rating => "integer",
            Self::Bigint | Self::Duration => "bigint",
            Self::Decimal => "numeric",
            Self::Percentage => "numeric(19,6)",
            Self::Float => "double precision",
            Self::Boolean => "boolean",
            Self::Varchar | Self::Text | Self::Color | Self::SingleSelect => "text",
            Self::Json => "jsonb",
            Self::MultiSelect | Self::Tags => "text[]",
            Self::Date => "date",
            Self::Datetime => "timestamp without time zone",
            Self::Timestamp => "timestamp with time zone",
            Self::Time => "time without time zone",
            Self::Money => "numeric(19,4)",
            Self::Link | Self::Uuid => "uuid",
            Self::IpAddress => "inet",
            Self::Url | Self::Email | Self::Phone | Self::ExternalId => "text",
        }
    }

    pub(super) fn sql_value(self, identifier: &str) -> String {
        match self {
            Self::Bigint | Self::Money | Self::Decimal | Self::Percentage | Self::Duration => {
                format!("{identifier}::text")
            }
            Self::IpAddress => format!("host({identifier})"),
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

// Writes may retain archived keys from this row only. Filters and archived
// snapshots can refer to any known key.
pub(super) fn members(
    column: &Column,
    input: &Value,
    previous: Option<&Value>,
    allow_archived: bool,
) -> Result<Vec<String>> {
    let error = |reason: &str| Error::Invalid(format!("{}: {reason}", column.name));
    let list = input
        .as_array()
        .filter(|v| v.len() <= 100)
        .ok_or_else(|| error("expected an array of up to 100 strings"))?;
    let mut seen = std::collections::BTreeSet::new();
    let mut result = Vec::with_capacity(list.len());
    for member in list {
        let raw = member
            .as_str()
            .ok_or_else(|| error("every entry must be a string"))?;
        let value = if column.kind == Kind::Tags {
            let tag = raw.trim();
            if raw.chars().any(char::is_control) || !(1..=100).contains(&tag.chars().count()) {
                return Err(error("tags require 1–100 characters without controls"));
            }
            tag
        } else {
            let Some(FieldSettings::MultiSelect { options }) = &column.settings else {
                return Err(error("multi-select options are unavailable"));
            };
            let option = options
                .iter()
                .find(|o| o.key == raw)
                .ok_or_else(|| error("unknown multi-select option key"))?;
            if option.archived
                && !allow_archived
                && !previous
                    .and_then(Value::as_array)
                    .is_some_and(|v| v.contains(member))
            {
                return Err(error("cannot assign an archived option"));
            }
            raw
        };
        if !seen.insert(value) {
            return Err(error("duplicate entry"));
        }
        result.push(value.to_owned());
    }
    Ok(result)
}

fn typed_value(column: &Column, input: &Value, filter: bool) -> Result<String> {
    let error = |reason: &str| Error::Invalid(format!("{}: {reason}", column.name));
    let string = || input.as_str().ok_or_else(|| error("expected a string"));
    match column.kind {
        Kind::Tags | Kind::MultiSelect => {
            Ok(Value::from(members(column, input, None, filter)?).to_string())
        }
        Kind::Decimal | Kind::Percentage => {
            let (precision, scale) = if column.kind == Kind::Percentage {
                (19, 6)
            } else if let Some(FieldSettings::Decimal { precision, scale }) = &column.settings {
                (*precision, *scale)
            } else {
                return Err(error("missing Decimal settings"));
            };
            fixed(string()?, precision, scale).ok_or_else(|| {
                error(&format!(
                    "expected a plain decimal string with at most {} whole and {scale} fractional digits",
                    precision - scale
                ))
            })
        }
        Kind::Duration => {
            let raw = string()?;
            raw.parse::<i64>()
                .ok()
                .filter(|_| raw.bytes().all(|b| b.is_ascii_digit()))
                .map(|n| n.to_string())
                .ok_or_else(|| {
                    error("expected whole milliseconds from 0 to 9223372036854775807 as a string")
                })
        }
        Kind::Url => {
            let raw = string()?;
            if raw.len() > 8192 {
                return Err(error("URL exceeds 8,192 bytes"));
            }
            let authority = raw
                .split_once("://")
                .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or_default())
                .unwrap_or_default();
            if authority.is_empty()
                || authority.contains('@')
                || authority.ends_with(':')
                || raw
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
                || !url::Url::parse(raw).is_ok_and(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.has_host()
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url
                            .domain()
                            .is_none_or(|d| valid_domain(d.strip_suffix('.').unwrap_or(d)))
                })
            {
                return Err(error(
                    "use an absolute HTTP or HTTPS URL with a valid host and no credentials, spaces or backslashes",
                ));
            }
            Ok(raw.into())
        }
        Kind::Email => {
            let raw = string()?;
            if raw.len() > 254
                || !raw.split_once('@').is_some_and(|(local, domain)| {
                    local.len() <= 64
                        && local.split('.').all(|atom| {
                            !atom.is_empty()
                                && atom.bytes().all(|b| {
                                    b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&b)
                                })
                        })
                        && valid_domain(domain)
                })
            {
                return Err(error("expected a single ASCII mailbox with a valid domain"));
            }
            Ok(raw.into())
        }
        Kind::Phone => {
            let raw = string()?;
            let mut digits = 0;
            let mut group = None;
            let invalid = || {
                error(
                    "use 1–15 digits, optional leading +, spaces, hyphens and parenthesized digit groups (64 characters maximum)",
                )
            };
            if raw.len() > 64 {
                return Err(invalid());
            }
            for byte in raw.strip_prefix('+').unwrap_or(raw).bytes() {
                match byte {
                    b'0'..=b'9' => digits += 1,
                    b' ' | b'-' if group.is_none() => (),
                    b'(' if group.is_none() => group = Some(digits),
                    b')' if group.is_some_and(|start| start < digits) => group = None,
                    _ => return Err(invalid()),
                }
            }
            if group.is_some() || !(1..=15).contains(&digits) {
                return Err(invalid());
            }
            Ok(raw.into())
        }
        Kind::Uuid => {
            let raw = string()?;
            raw.parse::<crate::Uuid>()
                .ok()
                .filter(|id| id.to_string().eq_ignore_ascii_case(raw))
                .map(|id| id.to_string())
                .ok_or_else(|| error("expected a hyphenated UUID"))
        }
        Kind::ExternalId => {
            let raw = string()?;
            if raw.trim().is_empty() || raw.len() > 8192 || raw.chars().any(char::is_control) {
                return Err(error(
                    "use a nonblank ID of up to 8,192 bytes without control characters",
                ));
            }
            Ok(raw.into())
        }
        Kind::IpAddress => string()?
            .parse::<std::net::IpAddr>()
            .map(|host| host.to_string())
            .map_err(|_| error("expected a single IPv4 or IPv6 host address")),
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
        Kind::Date | Kind::Datetime | Kind::Timestamp | Kind::Time => {
            validate_temporal(column.kind, input).map_err(error)
        }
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

fn fixed(raw: &str, precision: i32, scale: i32) -> Option<String> {
    if !(1..=38).contains(&precision) || !(0..=precision).contains(&scale) {
        return None;
    }
    let unsigned = raw.strip_prefix('-').unwrap_or(raw);
    let (whole, frac) = match unsigned.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (unsigned, ""),
    };
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    if whole.len() > (precision - scale) as usize || frac.len() > scale as usize {
        return None;
    }
    let mut value = String::new();
    if raw.starts_with('-') && (!whole.is_empty() || frac.bytes().any(|b| b != b'0')) {
        value.push('-');
    }
    value.push_str(if whole.is_empty() { "0" } else { whole });
    if scale > 0 {
        value.push('.');
        value.push_str(frac);
        value.extend(std::iter::repeat_n('0', scale as usize - frac.len()));
    }
    Some(value)
}

fn valid_domain(domain: &str) -> bool {
    domain.len() <= 253
        && domain.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Same normalization for table writes, filters and read-only expression previews.
pub fn validate_temporal(kind: Kind, input: &Value) -> std::result::Result<String, &'static str> {
    let value = input.as_str().ok_or("Expected a date or time string.")?;
    match kind {
        Kind::Date => valid_date(value)
            .then(|| value.to_owned())
            .ok_or("Use an ISO date, e.g. 2026-12-18."),
        Kind::Datetime => {
            const INVALID: &str =
                "Use a local date and time without an offset, e.g. 2026-12-18T12:00:00.";
            let (date, time) = value.split_once('T').ok_or(INVALID)?;
            if !valid_date(date) || value.parse::<NaiveDateTime>().is_err() {
                return Err(INVALID);
            }
            check_local_time(time, INVALID)?;
            Ok(value.to_owned())
        }
        Kind::Time => {
            check_local_time(value, "Use a local time without an offset, e.g. 12:00:00.")?;
            Ok(value.to_owned())
        }
        Kind::Timestamp => {
            const INVALID: &str = "Use an RFC 3339 timestamp, e.g. 2026-12-18T11:00:00Z.";
            if !value.get(..10).is_some_and(valid_date) {
                return Err(INVALID);
            }
            let parsed = DateTime::parse_from_rfc3339(value).map_err(|_| {
                if value.parse::<NaiveDateTime>().is_ok() {
                    "Include Z or an offset, e.g. 2026-12-18T12:00:00+01:00."
                } else {
                    INVALID
                }
            })?;
            if parsed.time().nanosecond() >= 1_000_000_000 {
                return Err(INVALID);
            }
            // Chrono ignores fractional digits beyond nanoseconds. Inspect the
            // original fraction too, so no nonzero digit is silently lost.
            if !parsed.time().nanosecond().is_multiple_of(1000)
                || value.split_once('.').is_some_and(|(_, tail)| {
                    tail.bytes()
                        .take_while(u8::is_ascii_digit)
                        .skip(6)
                        .any(|b| b != b'0')
                })
            {
                return Err("Use up to six fractional digits, e.g. 2026-12-18T11:00:00.123456Z.");
            }
            Ok(parsed
                .with_timezone(&Utc)
                .to_rfc3339_opts(SecondsFormat::AutoSi, true))
        }
        _ => Err("Expected a temporal column."),
    }
}

#[test]
fn clock_fits_each_column_without_rounding_across_midnight() {
    let instant = "2026-12-18T23:59:59.999999999Z".parse().unwrap();
    for (kind, expected) in [
        (Kind::Timestamp, "2026-12-18T23:59:59.999999+00:00"),
        (Kind::Datetime, "2026-12-18T23:59:59.999999"),
        (Kind::Date, "2026-12-18"),
        (Kind::Time, "23:59:59.999999"),
    ] {
        let value = kind.clock_value(instant, wormation_expr::Tz::UTC).unwrap();
        assert_eq!(value, expected);
        assert!(validate_temporal(kind, &value).is_ok());
    }
    assert!(
        Kind::Text
            .clock_value(instant, wormation_expr::Tz::UTC)
            .is_none()
    );
    assert!(
        Kind::Json
            .clock_value(instant, wormation_expr::Tz::UTC)
            .is_none()
    );
}

#[test]
fn temporal_values_and_safe_diagnostics() {
    let check = |kind, s: &str| validate_temporal(kind, &Value::from(s));
    for (kind, s) in [
        (Kind::Time, "00:59:59"),
        (Kind::Date, "2026-12-19"),
        (Kind::Datetime, "2026-12-19T00:59:59"),
    ] {
        assert_eq!(check(kind, s).unwrap(), s);
        assert!(check(kind, "2026-12-18T23:59:59Z").is_err());
        if kind != Kind::Date {
            assert!(
                check(kind, &format!("{s}.1234567"))
                    .unwrap_err()
                    .contains("six fractional")
            );
            assert_eq!(
                check(kind, &format!("{s}.123456")).unwrap(),
                format!("{s}.123456")
            );
        }
    }
    assert_eq!(
        check(Kind::Timestamp, "2026-12-19T00:59:59.123456000+01:00").unwrap(),
        "2026-12-18T23:59:59.123456Z"
    );
    for (s, hint) in [
        ("2026-12-18T11:00:00", "Include Z"),
        ("2026-02-30T00:00:00Z", "RFC 3339"),
        ("2026-12-18T11:00:00.123456789Z", "six fractional"),
        ("2026-12-18T11:00:00.0000000001Z", "six fractional"),
    ] {
        assert!(check(Kind::Timestamp, s).unwrap_err().contains(hint));
    }
}

fn valid_date(value: &str) -> bool {
    value.len() == 10
        && !value.starts_with("0000")
        && NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .is_ok_and(|date| date.format("%Y-%m-%d").to_string() == value)
}

fn check_local_time(value: &str, invalid: &'static str) -> std::result::Result<(), &'static str> {
    let time = NaiveTime::parse_from_str(value, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(value, "%H:%M:%S%.f"))
        .map_err(|_| invalid)?;
    if value.as_bytes().get(2) != Some(&b':') || time.nanosecond() >= 1_000_000_000 {
        return Err(invalid);
    }
    if !time.nanosecond().is_multiple_of(1000)
        || value
            .split_once('.')
            .is_some_and(|(_, fraction)| fraction.len() > 6)
    {
        return Err("Use up to six fractional digits for local time, e.g. 12:00:00.123456.");
    }
    Ok(())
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
