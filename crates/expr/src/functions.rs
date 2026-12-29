use std::{collections::BTreeSet, fmt::Write};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chrono::{DateTime, Days, NaiveDate, NaiveDateTime, TimeZone, Utc, format::Item};
use chrono_tz::Tz;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::{ExprError, random, to_text};
use chrono::{Datelike, Months, SubsecRound, TimeDelta};

/// Only the expression clock is limited to the precision of timestamp columns.
pub fn clock_instant(now: DateTime<Utc>) -> DateTime<Utc> {
    now.trunc_subsecs(6)
}

pub fn clock_text(now: DateTime<Utc>, zone: Tz) -> Value {
    clock_instant(now).with_timezone(&zone).to_rfc3339().into()
}

pub const MAX_BYTES: usize = 1024 * 1024;
pub const MAX_ITEMS: usize = 10_000;

pub struct Function {
    pub name: &'static str,
    pub signature: &'static str,
    pub description: &'static str,
    pub group: &'static str,
}

impl Function {
    pub fn method_signature(&self) -> Option<String> {
        let (_, arguments) = self.signature.split_once('(')?;
        let arguments = arguments.strip_suffix(')')?;
        if !arguments.is_empty() {
            let rest = arguments.split_once(", ").map_or("", |(_, rest)| rest);
            return Some(format!("{}({rest})", self.name));
        }
        None
    }
}

macro_rules! catalog {
    ($($group:literal => { $($name:ident($min:literal $(, $max:literal)?) => $signature:literal, $description:literal;)* })*) => {
        pub const FUNCTIONS: &[Function] = &[
            $($(Function {
                name: stringify!($name), signature: $signature, description: $description, group: $group,
            },)*)*
        ];

        fn arity(name: &str) -> Option<(usize, usize)> {
            match name {
                $($(stringify!($name) => Some(($min, catalog!(@max $min $(, $max)?))),)*)*
                _ => None,
            }
        }
    };
    (@max $min:literal, $max:literal) => { $max };
    (@max $min:literal) => { $min };
}

catalog! {
    "Text" => {
        endsWith(2) => "endsWith(text, suffix)", "Check for a literal, case-sensitive suffix.";
        upper(1) => "upper(text)", "Convert to uppercase.";
        lower(1) => "lower(text)", "Convert to lowercase.";
        trim(1) => "trim(text)", "Remove leading and trailing whitespace.";
        slug(1, 2) => "slug(text, language?)", "Join lowercase words with hyphens. Keep Unicode by default or use de (including regional tags like de-AT) for German umlauts and sharp S.";
        split(2) => "split(text, separator)", "Split a string into an array.";
        replace(3) => "replace(text, from, to)", "Replace all literal occurrences.";
        contains(2) => "contains(text, part)", "Check for a substring.";
        startsWith(2) => "startsWith(text, prefix)", "Check for a prefix.";
        slice(2, 3) => "slice(value, start, end?)", "Take a range of characters or items.";
        length(1) => "length(value)", "Count characters, items, or object keys.";
        padStart(2, 3) => "padStart(text, length, pad?)", "Pad with spaces or a supplied string.";
        urlEncode(1) => "urlEncode(text)", "Percent-encode a URL component.";
        escapeHtml(1) => "escapeHtml(text)", "Escape text for HTML content and quoted attributes.";
        base64(1) => "base64(text)", "Encode UTF-8 bytes with Base64.";
        hash(1, 3) => "hash(text, algorithm?, encoding?)", "Return a digest of UTF-8 text. Defaults to SHA-256 as hex.";
    }
    "Numbers" => {
        clamp(3) => "clamp(number, low, high)", "Limit a number to inclusive bounds. Low must not exceed high.";
        round(1) => "round(number)", "Round to the nearest integer.";
        floor(1) => "floor(number)", "Round down.";
        ceil(1) => "ceil(number)", "Round up.";
        abs(1) => "abs(number)", "Return the absolute value.";
        min(1, 32) => "min(numbers…)", "Return the lowest number from arguments or an array.";
        max(1, 32) => "max(numbers…)", "Return the highest number from arguments or an array.";
        toNumber(1) => "toNumber(value)", "Parse a finite number.";
        format(1, 2) => "format(number, decimals?)", "Format a number with fixed decimal places.";
    }
    "Arrays" => {
        compact(1) => "compact(array)", "Remove only nulls, preserving order and duplicates.";
        chunk(2) => "chunk(array, size)", "Group items by positive integer size, keeping a short final group.";
        first(1) => "first(array)", "Get the first item, or null.";
        last(1) => "last(array)", "Get the last item, or null.";
        join(1, 2) => "join(array, separator?)", "Join items as text.";
        map(2) => "map(array, path)", "Read a dot path from each item.";
        filter(3) => "filter(array, path, value)", "Keep items whose dot path equals a value.";
        sum(1) => "sum(array)", "Add numbers.";
        avg(1) => "avg(array)", "Average numbers, or return null if empty.";
        unique(1) => "unique(array)", "Keep the first occurrence of each value.";
        sort(1, 2) => "sort(array, path?)", "Sort values or sort objects by a dot path.";
        flatten(1) => "flatten(array)", "Flatten one level.";
        includes(2) => "includes(array, value)", "Check whether an array includes a value.";
        mapBy(2) => "mapBy(array, expression)", "Transform each element using $value and $index.";
        filterBy(2) => "filterBy(array, predicate)", "Keep elements where the predicate returns true.";
        findBy(2) => "findBy(array, predicate)", "Return the first element matching the predicate, or null.";
        range(2, 3) => "range(start, end, step?)", "List up to 10,000 integers from start to end. Includes the end when the step reaches it. Use a negative step to count down.";
    }
    "Objects" => {
        keys(1) => "keys(object)", "List object keys.";
        values(1) => "values(object)", "List object values.";
        entries(1) => "entries(object)", "List key and value pairs as objects, in key order.";
        fromEntries(1) => "fromEntries(array)", "Build an object from key and value pairs. For duplicate keys, the last value wins.";
        merge(2, 32) => "merge(objects…)", "Combine objects; later keys overwrite earlier keys.";
        pick(2) => "pick(object, keys)", "Keep the named keys.";
        omit(2) => "omit(object, keys)", "Remove the named keys.";
    }
    "Dates" => {
        add(3, 4) => "add(date, amount, unit, timezone?)", "Shift by signed integer elapsed milliseconds through hours, or calendar days through years. Months clamp to the last day.";
        plus(3, 4) => "plus(date, amount, unit, timezone?)", "Alias of add. Shift a date forward by the specified amount.";
        sub(3, 4) => "sub(date, amount, unit, timezone?)", "Subtract elapsed milliseconds through hours or calendar days through years. Months clamp to the last day.";
        minus(3, 4) => "minus(date, amount, unit, timezone?)", "Alias of sub. Shift a date backward by the specified amount.";
        startOf(2, 3) => "startOf(date, unit, timezone?)", "Local midnight at the start of a day, Monday week, month or year. Uses the flow time zone by default.";
        toUnix(1, 2) => "toUnix(date, unit?)", "Floor to Unix seconds (default) or milliseconds.";
        fromUnix(1, 2) => "fromUnix(integer, unit?)", "Convert safe integer Unix seconds (default) or milliseconds to UTC.";
        now(0) => "now()", "Current date and time in the flow time zone, including its UTC offset. Equivalent to $now.";
        today(0, 1) => "today(timezone?)", "Current calendar date in a time zone.";
        parseDate(1, 3) => "parseDate(text, format?, timezone?)", "Parse a date to RFC 3339.";
        toDateString(1, 2) => "toDateString(date, timezone?)", "Calendar date without an offset, e.g. 2026-03-05. Defaults to the flow time zone.";
        toTimeString(1, 2) => "toTimeString(date, timezone?)", "Time to whole seconds without an offset, e.g. 13:08:09. Defaults to the flow time zone.";
        toDateTimeString(1, 2) => "toDateTimeString(date, timezone?)", "Date and time to whole seconds without an offset, e.g. 2026-03-05T13:08:09. Defaults to the flow time zone.";
        formatDate(2, 3) => "formatDate(date, format, timezone?)", "Format a date with strftime.";
        addDays(2, 3) => "addDays(date, days, timezone?)", "Shift a date by calendar days.";
        diff(2, 3) => "diff(later, earlier, unit?)", "Subtract dates in seconds, minutes, hours, or days.";
        toIso(1) => "toIso(date)", "Return the date as an RFC 3339 UTC timestamp.";
    }
    "Types" => {
        defaultIfEmpty(2) => "defaultIfEmpty(value, fallback)", "Eager fallback for null or empty text, array or object. Retains false, zero and whitespace. Use ?? for lazy null fallback.";
        isEmpty(1) => "isEmpty(value)", "Check for null or an empty string, array, or object.";
        isNumber(1) => "isNumber(value)", "Check whether a value is a number.";
        toString(1) => "toString(value)", "Convert a value to display text.";
        toJson(1) => "toJson(value)", "Serialize a value as JSON text.";
        parseJson(1) => "parseJson(text)", "Parse JSON text.";
    }
    "Random" => {
        uuid(0, 1) => "uuid(version?)", "Generate a random v4 (default) or time-ordered v7 UUID. Changes on every call.";
        randomInt(2) => "randomInt(min, max)", "Pick a secure random integer, including both bounds. Changes on every call.";
        randomString(1, 2) => "randomString(length, characters?)", "Generate 1–1,024 secure random characters, alphanumeric by default. Changes on every call.";
        randomToken(0, 1) => "randomToken(bytes?)", "Generate a URL-safe token from 16–128 secure random bytes (default 32). Changes on every call.";
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> ExprError {
    ExprError::Evaluation(message.into())
}

fn text(value: &Value) -> Result<&str, ExprError> {
    value.as_str().ok_or_else(|| invalid("expected text"))
}

fn array(value: &Value) -> Result<&[Value], ExprError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid("expected an array"))
}

fn object(value: &Value) -> Result<&Map<String, Value>, ExprError> {
    value
        .as_object()
        .ok_or_else(|| invalid("expected an object"))
}

pub fn number(value: &Value) -> Result<f64, ExprError> {
    value.as_f64().ok_or_else(|| invalid("expected a number"))
}

pub fn finite(value: f64) -> Result<Value, ExprError> {
    if !value.is_finite() {
        return Err(invalid("the result is not a finite number"));
    }
    let mut result = Value::from(value);
    normalize_whole_number(&mut result);
    Ok(result)
}

/// Keep integer tokens intact, including ones too large to round-trip through f64.
pub fn normalize_whole_number(value: &mut Value) {
    if value.is_f64()
        && let Some(n) = value.as_f64()
        && n.fract() == 0.0
        && n.abs() <= 9_007_199_254_740_991.0
    {
        *value = Value::from(n as i64);
    }
}

fn integer(value: &Value) -> Result<i64, ExprError> {
    if let Some(value) = value.as_i64() {
        return Ok(value);
    }
    let value = number(value)?;
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        return Ok(value as i64);
    }
    Err(invalid("expected an integer"))
}

fn path<'a>(item: &'a Value, path: &str) -> &'a Value {
    path.split('.')
        .try_fold(item, |item, part| match item {
            Value::Array(values) => values.get(part.parse::<usize>().ok()?),
            value => value.get(part),
        })
        .unwrap_or(&Value::Null)
}

/// A total ordering for JSON values used by Sort and the expression library.
pub fn compare(left: &Value, right: &Value) -> std::cmp::Ordering {
    fn rank(value: &Value) -> u8 {
        match value {
            Value::Null => 0,
            Value::Bool(_) => 1,
            Value::Number(_) => 2,
            Value::String(_) => 3,
            Value::Array(_) => 4,
            Value::Object(_) => 5,
        }
    }
    match (left, right) {
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Number(a), Value::Number(b)) => {
            let integer = |number: &serde_json::Number| {
                number
                    .as_i64()
                    .map(i128::from)
                    .or_else(|| number.as_u64().map(i128::from))
            };
            let mixed = |integer: i128, float: f64| {
                integer.cmp(&(float as i128)).then_with(|| {
                    0.0_f64
                        .partial_cmp(&float.fract())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
            };
            match (integer(a), integer(b)) {
                (Some(a), Some(b)) => a.cmp(&b),
                (Some(a), None) => mixed(a, b.as_f64().unwrap_or_default()),
                (None, Some(b)) => mixed(b, a.as_f64().unwrap_or_default()).reverse(),
                _ => a
                    .as_f64()
                    .partial_cmp(&b.as_f64())
                    .unwrap_or(std::cmp::Ordering::Equal),
            }
        }
        (Value::String(a), Value::String(b)) => a.cmp(b),
        (Value::Array(_) | Value::Object(_), Value::Array(_) | Value::Object(_))
            if rank(left) == rank(right) =>
        {
            left.to_string().cmp(&right.to_string())
        }
        _ => rank(left).cmp(&rank(right)),
    }
}

fn range(start: i64, end: Option<i64>, length: usize) -> std::ops::Range<usize> {
    let length = length as i64;
    let offset = |index: i64| if index < 0 { (length + index).max(0) } else { index.min(length) } as usize;
    let start = offset(start);
    start..offset(end.unwrap_or(length)).max(start)
}

pub fn date(value: &str, format: Option<&str>, timezone: Tz) -> Result<DateTime<Tz>, ExprError> {
    if let Some(format) = format {
        if let Ok(date) = DateTime::parse_from_str(value, format) {
            return Ok(date.with_timezone(&timezone));
        }
    } else if let Ok(date) = DateTime::parse_from_rfc3339(value) {
        return Ok(date.with_timezone(&timezone));
    }
    let local = NaiveDateTime::parse_from_str(value, format.unwrap_or("%Y-%m-%dT%H:%M:%S"))
        .or_else(|_| {
            NaiveDate::parse_from_str(value, format.unwrap_or("%Y-%m-%d"))
                .map(|date| date.and_hms_opt(0, 0, 0).expect("midnight is valid"))
        })
        .map_err(|_| invalid("invalid date"))?;
    local_in_zone(local, timezone)
}

fn local_in_zone(local: NaiveDateTime, timezone: Tz) -> Result<DateTime<Tz>, ExprError> {
    timezone
        .from_local_datetime(&local)
        .single()
        .ok_or_else(|| invalid("local time is ambiguous or does not exist"))
}

pub(super) fn date_string_input(value: &Value, zone: Tz) -> Result<DateTime<Tz>, ExprError> {
    let value = text(value)?;
    match date(value, None, zone) {
        // Internal Table local datetimes can include fractional seconds.
        // Keep the existing default input format for other date functions.
        Err(error) if value.contains('.') => {
            let local = NaiveDateTime::parse_from_str(value, "%FT%T%.f").map_err(|_| error)?;
            local_in_zone(local, zone)
        }
        result => result,
    }
}

fn date_string(value: &Value, zone: Tz, pattern: &str) -> Result<Value, ExprError> {
    let dt = date_string_input(value, zone)?;
    Ok(dt.format(pattern).to_string().into())
}

pub fn format_date(date: DateTime<Tz>, pattern: &str) -> Result<String, ExprError> {
    let pattern = chrono::format::StrftimeItems::new(pattern)
        .parse()
        .map_err(|_| invalid("invalid date format"))?;
    let mut result = String::new();
    for item in pattern {
        match item {
            Item::Literal(text) | Item::Space(text) => result.push_str(text),
            item => write!(result, "{}", date.format_with_items(std::iter::once(item)))
                .map_err(|_| invalid("date format cannot be rendered"))?,
        }
        if result.len() > MAX_BYTES {
            return Err(ExprError::Limit("formatted date size"));
        }
    }
    Ok(result)
}

pub fn shift_days(date: DateTime<Tz>, days: i64) -> Result<DateTime<Tz>, ExprError> {
    let duration = Days::new(days.unsigned_abs());
    if days < 0 {
        date.checked_sub_days(duration)
    } else {
        date.checked_add_days(duration)
    }
    .ok_or_else(|| {
        invalid("invalid date after shift: out of range, ambiguous or nonexistent local time")
    })
}

pub fn value_size(value: &Value) -> Result<usize, ExprError> {
    fn size(value: &Value, remaining: &mut usize, depth: usize) -> Result<(), ExprError> {
        if depth > 64 {
            return Err(ExprError::Limit("value nesting"));
        }
        let bytes = match value {
            Value::String(s) => s.len() + 2,
            Value::Array(values) if values.len() <= MAX_ITEMS => {
                for value in values {
                    size(value, remaining, depth + 1)?;
                }
                values.len() + 2
            }
            Value::Object(values) if values.len() <= MAX_ITEMS => {
                for (key, value) in values {
                    *remaining = remaining
                        .checked_sub(key.len() + 3)
                        .ok_or(ExprError::Limit("value size"))?;
                    size(value, remaining, depth + 1)?;
                }
                values.len() + 2
            }
            Value::Array(_) | Value::Object(_) => return Err(ExprError::Limit("collection size")),
            _ => 24,
        };
        *remaining = remaining
            .checked_sub(bytes)
            .ok_or(ExprError::Limit("value size"))?;
        Ok(())
    }
    let mut remaining = MAX_BYTES;
    size(value, &mut remaining, 0)?;
    Ok(MAX_BYTES - remaining)
}

fn safe_integer(value: &Value) -> Result<i64, ExprError> {
    let n = integer(value)?;
    if n.unsigned_abs() > 9_007_199_254_740_991 {
        return Err(invalid("expected a safe JSON integer"));
    }
    Ok(n)
}

fn integers(start: i64, end: i64, step: i64) -> Result<Value, ExprError> {
    if step == 0 {
        return Err(invalid("range step must not be 0"));
    }
    // Safe integers keep these differences within i64.
    let distance = end - start;
    if distance != 0 && (distance > 0) != (step > 0) {
        return Err(invalid(
            "range step points away from the end; use a negative step to count down",
        ));
    }
    let count = distance / step + 1;
    if count > MAX_ITEMS as i64 {
        return Err(ExprError::Limit("range size (10,000 integers)"));
    }
    Ok(Value::Array(
        (0..count)
            .map(|index| (start + index * step).into())
            .collect(),
    ))
}

fn timestamp(dt: DateTime<impl TimeZone>) -> Result<Value, ExprError> {
    let dt = dt.fixed_offset();
    if !(0..=9999).contains(&dt.year()) {
        return Err(invalid("date outside RFC 3339 range"));
    }
    Ok(dt.to_rfc3339().into())
}

fn shift(dt: DateTime<Tz>, n: i64, unit: &str) -> Result<Value, ExprError> {
    let overflow = || invalid("date shift out of range or local time is ambiguous or nonexistent");
    let ms = match unit {
        "millisecond" | "milliseconds" => 1,
        "second" | "seconds" => 1000,
        "minute" | "minutes" => 60_000,
        "hour" | "hours" => 3_600_000,
        "day" | "days" => return timestamp(shift_days(dt, n)?),
        "week" | "weeks" => {
            return timestamp(shift_days(dt, n.checked_mul(7).ok_or_else(overflow)?)?);
        }
        "month" | "months" | "year" | "years" => {
            let factor = if unit.starts_with('y') { 12 } else { 1 };
            let count = u32::try_from(n.unsigned_abs())
                .ok()
                .and_then(|v| v.checked_mul(factor))
                .ok_or_else(overflow)?;
            let months = Months::new(count);
            let target = if n < 0 {
                dt.checked_sub_months(months)
            } else {
                dt.checked_add_months(months)
            };
            return timestamp(target.ok_or_else(overflow)?);
        }
        _ => {
            return Err(invalid(
                "unknown date shift unit; use milliseconds, seconds, minutes, hours, days, weeks, months or years",
            ));
        }
    };
    let delta = n
        .checked_mul(ms)
        .and_then(TimeDelta::try_milliseconds)
        .ok_or_else(overflow)?;
    timestamp(dt.checked_add_signed(delta).ok_or_else(overflow)?)
}

fn boundary(dt: DateTime<Tz>, unit: &str) -> Result<Value, ExprError> {
    let day = dt.date_naive();
    let start = match unit {
        "day" | "days" => Some(day),
        "week" | "weeks" => {
            day.checked_sub_days(Days::new(day.weekday().num_days_from_monday().into()))
        }
        "month" | "months" => day.with_day(1),
        "year" | "years" => day.with_ordinal(1),
        _ => return Err(invalid("startOf requires day, week, month or year")),
    }
    .and_then(|d| d.and_hms_opt(0, 0, 0))
    .and_then(|d| dt.timezone().from_local_datetime(&d).single());
    timestamp(start.ok_or_else(|| invalid("local midnight is ambiguous or nonexistent"))?)
}

pub fn call(name: &str, args: &[Value], now: DateTime<Utc>) -> Result<Value, ExprError> {
    call_in_zone(name, args, now, chrono_tz::UTC)
}

pub fn call_in_zone(
    name: &str,
    args: &[Value],
    now: DateTime<Utc>,
    default_zone: Tz,
) -> Result<Value, ExprError> {
    let timezone = |value: Option<&Value>| match value {
        None => Ok(default_zone),
        Some(value) => text(value)?
            .parse()
            .map_err(|_| invalid("expected an IANA time zone")),
    };
    let (min, max) = arity(name).ok_or_else(|| invalid(format!("unknown function `{name}`")))?;
    if !(min..=max).contains(&args.len()) {
        return Err(invalid(format!("wrong number of arguments for `{name}`")));
    }
    let first = args.first().unwrap_or(&Value::Null);
    let out = match name {
        "slug" => {
            let input = text(first)?;
            value_size(first)?;
            let language = match args.get(1) {
                None => crate::SlugLanguage::Unicode,
                Some(tag) => tag.as_str().and_then(crate::SlugLanguage::from_tag).ok_or_else(|| {
                    invalid("slug language must be de or de followed by a two-letter region, e.g. de-AT")
                })?,
            };
            crate::slug(input, language).into()
        }
        "endsWith" => text(first)?.ends_with(text(&args[1])?).into(),
        "clamp" => {
            let (low, high) = (number(&args[1])?, number(&args[2])?);
            if low > high {
                return Err(invalid("clamp low must not exceed high"));
            }
            finite(number(first)?.clamp(low, high))?
        }
        "compact" => Value::Array(
            array(first)?
                .iter()
                .filter(|v| !v.is_null())
                .cloned()
                .collect(),
        ),
        "chunk" => {
            let size = usize::try_from(safe_integer(&args[1])?)
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("chunk size must be positive"))?;
            let values = array(first)?;
            if value_size(first)? + 3 * values.len().div_ceil(size) > MAX_BYTES {
                return Err(ExprError::Limit("chunk output size"));
            }
            Value::Array(
                values
                    .chunks(size)
                    .map(|v| Value::Array(v.to_vec()))
                    .collect(),
            )
        }
        "lower" => text(first)?.to_lowercase().into(),
        "upper" => text(first)?.to_uppercase().into(),
        "trim" => text(first)?.trim().into(),
        "contains" => text(first)?.contains(text(&args[1])?).into(),
        "startsWith" => text(first)?.starts_with(text(&args[1])?).into(),
        "split" => {
            let values = text(first)?
                .split(text(&args[1])?)
                .take(MAX_ITEMS + 1)
                .map(Value::from)
                .collect::<Vec<_>>();
            Value::Array(values)
        }
        "replace" => {
            let src = text(first)?;
            let from = text(&args[1])?;
            let to = text(&args[2])?;
            let n = src.matches(from).count();
            if src
                .len()
                .saturating_add(n.saturating_mul(to.len().saturating_sub(from.len())))
                > MAX_BYTES
            {
                return Err(ExprError::Limit("replacement size"));
            }
            src.replace(from, to).into()
        }
        "slice" => {
            let start = integer(&args[1])?;
            let end = args.get(2).map(integer).transpose()?;
            if let Some(text) = first.as_str() {
                let selected = range(start, end, text.chars().count());
                text.chars()
                    .skip(selected.start)
                    .take(selected.len())
                    .collect::<String>()
                    .into()
            } else {
                let array = array(first)?;
                Value::Array(array[range(start, end, array.len())].to_vec())
            }
        }
        "length" => match first {
            Value::String(text) => text.chars().count().into(),
            Value::Array(items) => items.len().into(),
            Value::Object(map) => map.len().into(),
            _ => return Err(invalid("length requires a string, array, or object")),
        },
        "padStart" => {
            let src = text(first)?;
            let total = usize::try_from(integer(&args[1])?)
                .map_err(|_| invalid("length must be non-negative"))?;
            let pad = args.get(2).map(text).transpose()?.unwrap_or(" ");
            let count = total.saturating_sub(src.chars().count());
            if count > MAX_BYTES / 4 {
                return Err(ExprError::Limit("padding length"));
            }
            let mut out: String = pad.chars().cycle().take(count).collect();
            out.push_str(src);
            out.into()
        }
        "urlEncode" => url::form_urlencoded::byte_serialize(text(first)?.as_bytes())
            .collect::<String>()
            .replace('+', "%20")
            .into(),
        "escapeHtml" => {
            let source = text(first)?;
            let mut out = String::with_capacity(source.len());
            for c in source.chars() {
                match c {
                    '&' => out.push_str("&amp;"),
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    '"' => out.push_str("&quot;"),
                    '\'' => out.push_str("&#39;"),
                    _ => out.push(c),
                }
                if out.len() > MAX_BYTES {
                    return Err(ExprError::Limit("escaped text size"));
                }
            }
            out.into()
        }
        "base64" => STANDARD.encode(text(first)?).into(),
        "hash" => {
            let data = text(first)?.as_bytes();
            let digest = match args.get(1).map(text).transpose()?.unwrap_or("sha256") {
                "sha256" => Sha256::digest(data).to_vec(),
                "sha384" => Sha384::digest(data).to_vec(),
                "sha512" => Sha512::digest(data).to_vec(),
                "md5" => md5::Md5::digest(data).to_vec(),
                _ => {
                    return Err(invalid(
                        "hash algorithm must be sha256, sha384, sha512 or md5",
                    ));
                }
            };
            match args.get(2).map(text).transpose()?.unwrap_or("hex") {
                "hex" => hex::encode(digest).into(),
                "base64" => STANDARD.encode(digest).into(),
                "base64url" => URL_SAFE_NO_PAD.encode(digest).into(),
                _ => return Err(invalid("hash encoding must be hex, base64 or base64url")),
            }
        }
        "round" => finite(number(first)?.round())?,
        "floor" => finite(number(first)?.floor())?,
        "ceil" => finite(number(first)?.ceil())?,
        "abs" => finite(number(first)?.abs())?,
        "min" | "max" => {
            let values = first
                .as_array()
                .filter(|_| args.len() == 1)
                .map_or(args, Vec::as_slice);
            let mut values = values.iter().map(number);
            let Some(first) = values.next() else {
                return Ok(Value::Null);
            };
            let combine = if name == "min" { f64::min } else { f64::max };
            finite(values.try_fold(first?, |value, next| Ok(combine(value, next?)))?)?
        }
        "toNumber" => finite(match first {
            Value::String(text) => text
                .trim()
                .parse()
                .map_err(|_| invalid("expected a number"))?,
            _ => number(first)?,
        })?,
        "format" => {
            let decimals = args.get(1).map(integer).transpose()?.unwrap_or(0);
            if !(0..=20).contains(&decimals) {
                return Err(invalid("decimals must be between 0 and 20"));
            }
            format!("{:.*}", decimals as usize, number(first)?).into()
        }
        "first" => array(first)?.first().cloned().unwrap_or(Value::Null),
        "last" => array(first)?.last().cloned().unwrap_or(Value::Null),
        "join" => {
            let separator = args.get(1).map(text).transpose()?.unwrap_or(",");
            let mut result = String::new();
            for (index, item) in array(first)?.iter().enumerate() {
                let value = to_text(item);
                if result
                    .len()
                    .saturating_add(value.len())
                    .saturating_add(separator.len())
                    > MAX_BYTES
                {
                    return Err(ExprError::Limit("joined text size"));
                }
                if index > 0 {
                    result.push_str(separator);
                }
                result.push_str(&value);
            }
            result.into()
        }
        "map" => {
            let field = text(&args[1])?;
            Value::Array(
                array(first)?
                    .iter()
                    .map(|item| path(item, field).clone())
                    .collect(),
            )
        }
        "filter" => {
            let field = text(&args[1])?;
            Value::Array(
                array(first)?
                    .iter()
                    .filter(|item| path(item, field) == &args[2])
                    .cloned()
                    .collect(),
            )
        }
        "sum" | "avg" => {
            let values = array(first)?;
            let sum = values
                .iter()
                .try_fold(0.0, |sum, value| Ok(sum + number(value)?))?;
            match name {
                "sum" => finite(sum)?,
                _ if values.is_empty() => Value::Null,
                _ => finite(sum / values.len() as f64)?,
            }
        }
        "unique" => {
            let mut seen = BTreeSet::new();
            Value::Array(
                array(first)?
                    .iter()
                    .filter(|item| seen.insert(item.to_string()))
                    .cloned()
                    .collect(),
            )
        }
        "sort" => {
            let field = args.get(1).map(text).transpose()?;
            let mut items = array(first)?.to_vec();
            items.sort_by(|a, b| {
                field.map_or_else(
                    || compare(a, b),
                    |field| compare(path(a, field), path(b, field)),
                )
            });
            Value::Array(items)
        }
        "flatten" => {
            let mut values = Vec::new();
            for item in array(first)? {
                if let Value::Array(inner) = item {
                    values.extend(inner.iter().cloned());
                } else {
                    values.push(item.clone());
                }
            }
            Value::Array(values)
        }
        "includes" => array(first)?.contains(&args[1]).into(),
        "keys" => Value::Array(object(first)?.keys().cloned().map(Value::from).collect()),
        "values" => Value::Array(object(first)?.values().cloned().collect()),
        "entries" => {
            let object = object(first)?;
            // Each pair adds a wrapper, so check the size before cloning.
            const PAIR: usize = r#"{"key":"","value":}"#.len();
            if value_size(first)? + PAIR * object.len() > MAX_BYTES {
                return Err(ExprError::Limit("collection size"));
            }
            Value::Array(
                object
                    .iter()
                    .map(|(key, value)| json!({"key": key, "value": value}))
                    .collect(),
            )
        }
        "fromEntries" => Value::Object(
            array(first)?
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    let key = entry.get("key").and_then(Value::as_str);
                    match (key, entry.get("value")) {
                        (Some(key), Some(value)) => Ok((key.to_owned(), value.clone())),
                        _ => Err(invalid(format!(
                            "`fromEntries` needs a text `key` and a `value` in element {index}"
                        ))),
                    }
                })
                .collect::<Result<_, _>>()?,
        ),
        "merge" => {
            let mut values = Map::new();
            for arg in args {
                values.extend(object(arg)?.clone());
                let merged = Value::Object(values);
                value_size(&merged)?;
                let Value::Object(map) = merged else {
                    unreachable!()
                };
                values = map;
            }
            Value::Object(values)
        }
        "pick" | "omit" => {
            let keys = array(&args[1])?
                .iter()
                .map(text)
                .collect::<Result<BTreeSet<_>, _>>()?;
            let keep = name == "pick";
            Value::Object(
                object(first)?
                    .iter()
                    .filter(|(key, _)| keys.contains(key.as_str()) == keep)
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
            )
        }
        "add" | "plus" | "sub" | "minus" => {
            let dt = date(text(first)?, None, timezone(args.get(3))?)?;
            let amount = safe_integer(&args[1])?;
            let delta = if matches!(name, "sub" | "minus") {
                amount
                    .checked_neg()
                    .ok_or_else(|| invalid("date shift out of range"))?
            } else {
                amount
            };
            shift(dt, delta, text(&args[2])?)?
        }
        "startOf" => boundary(
            date(text(first)?, None, timezone(args.get(2))?)?,
            text(&args[1])?,
        )?,
        "toUnix" | "fromUnix" => {
            let ms = match args.get(1).map(text).transpose()?.unwrap_or("seconds") {
                "seconds" => false,
                "milliseconds" => true,
                _ => return Err(invalid("Unix unit must be seconds or milliseconds")),
            };
            if name == "toUnix" {
                let dt = date(text(first)?, None, default_zone)?;
                let n = if ms {
                    dt.timestamp_millis()
                } else {
                    dt.timestamp()
                };
                safe_integer(&Value::from(n))?.into()
            } else {
                let n = safe_integer(first)?;
                let dt = if ms {
                    DateTime::from_timestamp_millis(n)
                } else {
                    DateTime::from_timestamp(n, 0)
                };
                timestamp(dt.ok_or_else(|| invalid("Unix timestamp out of range"))?)?
            }
        }
        "now" => clock_text(now, default_zone),
        "today" => now
            .with_timezone(&timezone(args.first())?)
            .date_naive()
            .to_string()
            .into(),
        "parseDate" => date(
            text(first)?,
            args.get(1).map(text).transpose()?,
            timezone(args.get(2))?,
        )?
        .to_rfc3339()
        .into(),
        "toDateString" => date_string(first, timezone(args.get(1))?, "%F")?,
        "toTimeString" => date_string(first, timezone(args.get(1))?, "%T")?,
        "toDateTimeString" => date_string(first, timezone(args.get(1))?, "%FT%T")?,
        "formatDate" => format_date(
            date(text(first)?, None, timezone(args.get(2))?)?,
            text(&args[1])?,
        )?
        .into(),
        "addDays" => shift_days(
            date(text(first)?, None, timezone(args.get(2))?)?,
            integer(&args[1])?,
        )?
        .to_rfc3339()
        .into(),
        "diff" => {
            let difference = date(text(first)?, None, default_zone)?
                - date(text(&args[1])?, None, default_zone)?;
            let divisor = match args.get(2).map(text).transpose()?.unwrap_or("seconds") {
                "seconds" => 1000.0,
                "minutes" => 60_000.0,
                "hours" => 3_600_000.0,
                "days" => 86_400_000.0,
                _ => {
                    return Err(invalid(
                        "diff unit must be seconds, minutes, hours, or days",
                    ));
                }
            };
            finite(difference.num_milliseconds() as f64 / divisor)?
        }
        "toIso" => date(text(first)?, None, default_zone)?
            .with_timezone(&Utc)
            .to_rfc3339()
            .into(),
        "isEmpty" | "defaultIfEmpty" => {
            let empty = match first {
                Value::Null => true,
                Value::String(s) => s.is_empty(),
                Value::Array(values) => values.is_empty(),
                Value::Object(values) => values.is_empty(),
                _ => false,
            };
            if name == "isEmpty" {
                empty.into()
            } else {
                args[usize::from(empty)].clone()
            }
        }
        "isNumber" => first.is_number().into(),
        "toString" => to_text(first).into(),
        "toJson" => first.to_string().into(),
        "parseJson" => serde_json::from_str(text(first)?).map_err(|_| invalid("invalid JSON"))?,
        "range" => integers(
            safe_integer(first)?,
            safe_integer(&args[1])?,
            args.get(2).map(safe_integer).transpose()?.unwrap_or(1),
        )?,
        "uuid" => random::uuid(args.first().map(text).transpose()?)?.into(),
        "randomInt" => random::integer(safe_integer(first)?, safe_integer(&args[1])?)?.into(),
        "randomString" => {
            random::string(safe_integer(first)?, args.get(1).map(text).transpose()?)?.into()
        }
        "randomToken" => {
            random::token(args.first().map(safe_integer).transpose()?.unwrap_or(32))?.into()
        }
        _ => unreachable!("function arity already checked"),
    };
    value_size(&out)?;
    Ok(out)
}
