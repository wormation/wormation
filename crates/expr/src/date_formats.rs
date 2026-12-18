//! Authoring metadata and advisory checks. Saved expressions always use Chrono
//! directly; a literal that resembles another dialect remains legal text.
use std::sync::LazyLock;

use chrono::format::{Fixed, Item, Numeric, StrftimeItems};
use regex::Regex;
use serde_json::Value;

use crate::{
    ExprError, Scope, eval, is_template,
    parser::{self, Expr},
    render_with,
};

pub struct Format {
    pub code: &'static str,
    pub meaning: &'static str,
    pub example: String,
    pub pattern: bool,
    pub parse_only: bool,
    pub format_only: bool,
}

const PATTERNS: &[(&str, &str)] = &[
    ("%Y-%m-%d", "ISO date"),
    ("%d.%m.%Y", "Day, month, year"),
    ("%H:%M:%S", "Local time"),
    ("%Y-%m-%dT%H:%M:%S", "Local date and time"),
    ("%FT%T%.6f%:z", "Timestamp with offset and microseconds"),
    ("%d.%m.%Y %H:%M:%S", "Day, month, year and time"),
    ("%I:%M %p", "12-hour time"),
];

const CODES: &[(&str, &str)] = &[
    ("%Y", "Year, four digits"),
    ("%m", "Month, 01–12"),
    ("%d", "Day of month, 01–31"),
    ("%H", "Hour, 00–23"),
    ("%M", "Minute, 00–59"),
    ("%S", "Second"),
    ("%:z", "UTC offset with colon"),
    ("%.3f", "Milliseconds including dot"),
    ("%.6f", "Microseconds including dot"),
    ("%F", "ISO date (%Y-%m-%d)"),
    ("%T", "24-hour time (%H:%M:%S)"),
    ("%+", "RFC 3339 timestamp, variable precision"),
    ("%s", "Unix timestamp in seconds"),
    ("%y", "Year, last two digits"),
    ("%C", "Year divided by 100"),
    ("%q", "Quarter, 1–4"),
    ("%b", "Abbreviated month name"),
    ("%h", "Abbreviated month name (alias of %b)"),
    ("%B", "Full month name"),
    ("%e", "Day of month, space-padded"),
    ("%j", "Day of year, 001–366"),
    ("%a", "Abbreviated weekday"),
    ("%A", "Full weekday"),
    ("%w", "Weekday, Sunday = 0"),
    ("%u", "Weekday, Monday = 1"),
    ("%U", "Week number, Sunday first"),
    ("%W", "Week number, Monday first"),
    ("%G", "ISO week year"),
    ("%g", "ISO week year, last two digits"),
    ("%V", "ISO week number"),
    ("%D", "Month/day/year (%m/%d/%y)"),
    ("%x", "Date (%m/%d/%y)"),
    ("%v", "Day, short month name and year"),
    ("%I", "Hour, 01–12"),
    ("%k", "Hour, 0–23, space-padded"),
    ("%l", "Hour, 1–12, space-padded"),
    ("%p", "AM or PM"),
    ("%P", "am or pm"),
    ("%R", "Hour and minute (%H:%M)"),
    ("%r", "12-hour time with AM or PM"),
    ("%X", "Time (%H:%M:%S)"),
    ("%c", "Weekday, date and time"),
    ("%f", "Nanoseconds, nine digits without dot"),
    ("%.f", "Fraction including dot, variable precision"),
    ("%.9f", "Nanoseconds including dot"),
    ("%3f", "Milliseconds without dot"),
    ("%6f", "Microseconds without dot"),
    ("%9f", "Nanoseconds without dot"),
    ("%z", "UTC offset without colon"),
    ("%::z", "Offset with seconds; reads +01:00 like %:z"),
    ("%:::z", "Offset hours only; reads +01:00 like %:z"),
    ("%#z", "Parse only: offset with optional minutes"),
    ("%Z", "Zone abbreviation; ignored on input"),
    ("%%", "Literal percent"),
    ("%t", "Tab"),
    ("%n", "Newline"),
    ("%-d", "No padding (numeric codes: %-)"),
    ("%_d", "Space padding (numeric codes: %_)"),
    ("%0d", "Zero padding (numeric codes: %0)"),
];

pub static FORMATS: LazyLock<Vec<Format>> = LazyLock::new(|| {
    let date = crate::date(
        "2026-03-05T13:08:09.123456789Z",
        None,
        chrono_tz::Europe::Berlin,
    )
    .unwrap();
    PATTERNS
        .iter()
        .chain(CODES)
        .map(|&(code, meaning)| {
            let parse_only = code == "%#z";
            let example = if parse_only {
                "+01".into()
            } else {
                crate::format_date(date, code)
                    .expect("catalog date format")
                    .replace('\n', "\\n")
                    .replace('\t', "\\t")
            };
            let pattern = PATTERNS.iter().any(|(s, _)| *s == code);
            Format {
                code,
                meaning,
                // Time-only patterns render correctly but cannot supply a
                // calendar date to parseDate on their own.
                format_only: pattern && crate::date(&example, Some(code), date.timezone()).is_err(),
                example,
                pattern,
                parse_only,
            }
        })
        .collect()
});

pub fn reference() -> String {
    let mut text = String::from(
        r#"For Internal Table mappings and filters, prefer {{ $now }} alone for the current value in Date, Time, Date and time, and Date and time with time zone. The column supplies the format. Only the zoned type takes an offset. Never append Z to a local value. Explicit formats and input data must already fit the column.
In expressions, {{ $now }} and {{ now() }} return the current timestamp with the flow time zone's offset. Use {{ $now.toIso() }} for UTC.
Omit the time zone to use the flow default for calendar operations, local columns, Schedule and Date & Time. A flow can inherit the tenant default (initially UTC). Explicit IANA zones including "UTC" override inheritance. For text without an offset prefer {{ $json.created_at.toDateString() }}, {{ $now.toTimeString() }} or {{ $now.toDateTimeString("Europe/Berlin") }}. They omit fractional seconds. Use formatDate for custom formats.
Chrono strftime for formatDate, parseDate and Date & Time. Codes are case-sensitive. Plain text prints literally: use %Y-%m-%d, never YYYY-MM-DD or yyyy-MM-dd. format is numeric; toFormat does not exist. Only use literal Z in UTC. Parse: {{ parseDate("05.03.2026 14:08:09", "%d.%m.%Y %H:%M:%S", "Europe/Berlin") }} → 2026-03-05T14:08:09+01:00. Use a complete date when parsing. See Expression help → Format codes.
Examples: {{ formatDate("2026-03-05T13:08:09.123456789Z", "%d.%m.%Y", "Europe/Berlin") }} → 05.03.2026. Numeric padding: %- none, %_ space, %0 zero."#,
    );
    for entry in FORMATS.iter() {
        text.push_str(&format!(
            "\n{}: {}{} ({})",
            entry.code,
            entry.meaning,
            if entry.format_only {
                " (format only)"
            } else {
                ""
            },
            entry.example
        ));
    }
    text
}

#[derive(Default, Debug)]
pub struct Advice {
    timezone: chrono_tz::Tz,
    pub warning: Option<String>,
    pub needs_sample: bool,
    pub needs_run: bool,
    pub dynamic_format: bool,
}

// Keep this independent of the completion list: valid padding variants and
// intentional text must keep working, including on Chrono upgrades.
fn pattern_warning(pattern: &str, parsing: bool) -> Option<String> {
    static FOREIGN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"YYYY|yyyy|YY-MM-DD|MM[-/.](?:DD|dd)|(?:DD|dd)[-/.]MM|(?:HH|hh):mm|mm:ss")
            .unwrap()
    });
    static DIRECTIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"%[-_0#:.369]*(?:[a-zA-Z%]|$)").unwrap());
    for token in DIRECTIVE.find_iter(pattern).map(|m| m.as_str()) {
        if token == "%#z" && !parsing {
            return Some("%#z is for parsing only. Use %:z to format an offset.".into());
        }
        if StrftimeItems::new(token).any(|item| matches!(item, Item::Error)) {
            let code = token.chars().take(8).collect::<String>();
            return Some(format!(
                "Unsupported date code {code}. Use Format codes, e.g. %Y-%m-%d or %H:%M:%S."
            ));
        }
    }
    for item in StrftimeItems::new(pattern) {
        match item {
            Item::Error => return Some("Invalid date format. Choose a code from Format codes. Use %% for a literal percent.".into()),
            Item::Literal(text) if FOREIGN.is_match(text) => return Some(
                "This pattern contains literal date tokens. Use %Y-%m-%d for a date or %H:%M:%S for a time (%m = month, %M = minute).".into()
            ),
            _ => {}
        }
    }
    None
}

pub fn checked_pattern(pattern: &str, parsing: bool, zone: Option<&str>) -> Option<String> {
    if let Some(warning) = pattern_warning(pattern, parsing) {
        return Some(warning);
    }
    if parsing {
        // A time alone cannot identify a date, including aliases such as %T.
        // Chrono expands compound directives (%F, %x, …) into their parts.
        if !pattern.is_empty()
            && !StrftimeItems::new(pattern).any(|item| {
                matches!(
                    item,
                    Item::Numeric(
                        Numeric::Year
                            | Numeric::YearMod100
                            | Numeric::IsoYear
                            | Numeric::IsoYearMod100
                            | Numeric::Timestamp,
                        _
                    ) | Item::Fixed(Fixed::RFC3339 | Fixed::RFC2822)
                )
            })
        {
            return Some(
                "Include a calendar date when parsing a time, e.g. %Y-%m-%d %H:%M:%S.".into(),
            );
        }
    } else if pattern.ends_with('Z')
        && !pattern.ends_with("%Z")
        && pattern.contains('%')
        && zone.is_some_and(|z| !matches!(z, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Zulu"))
    {
        return Some("A literal Z means UTC. Use %:z for the selected time zone.".into());
    }
    None
}

impl Advice {
    fn check_call<'a, 'src: 'a>(
        &mut self,
        name: &str,
        mut values: impl Iterator<Item = &'a Expr<'src>>,
    ) -> Option<String> {
        let value = values.next();
        let second = values.next();
        let (pattern, zone) = match name {
            "toFormat" | "strftime" => {
                return Some("Use formatDate($now, \"%Y-%m-%d\") with strftime codes.".into());
            }
            "format"
                if matches!(
                    value,
                    Some(Expr::Variable("$now") | Expr::Call("now", _, _))
                ) || matches!(second, Some(Expr::Literal(Value::String(_)))) =>
            {
                return Some("format is numeric. Use formatDate($now, \"%Y-%m-%d\").".into());
            }
            "formatDate" | "parseDate" => (second, values.next()),
            "toDateString" | "toTimeString" | "toDateTimeString" => (None, second),
            _ => return None,
        };
        let parsing = name == "parseDate";
        if value.is_none() || (name == "formatDate" && pattern.is_none()) || values.next().is_some()
        {
            let args = match name {
                "formatDate" => "value, format and optional time zone",
                "parseDate" => "value, optional format and optional time zone",
                _ => "date and optional time zone",
            };
            return Some(format!("Check the arguments to {name}: {args}."));
        }
        let zone = match zone {
            Some(Expr::Literal(value)) => {
                let Some(tz) = value.as_str().and_then(|s| s.parse::<chrono_tz::Tz>().ok()) else {
                    return Some("Use an IANA time zone such as Europe/Berlin or UTC.".into());
                };
                Some(tz)
            }
            Some(_) => {
                self.dynamic_format |= pattern.is_some();
                None
            }
            None => Some(self.timezone),
        };
        match pattern {
            Some(Expr::Literal(Value::String(s))) => {
                checked_pattern(s, parsing, zone.map(|tz| tz.name()))
            }
            Some(Expr::Literal(_)) => Some("Use a quoted date format such as \"%Y-%m-%d\".".into()),
            Some(_) => {
                self.dynamic_format = true;
                None
            }
            None if parsing => None,
            None => {
                // Only validate a literal date when its zone is known.
                let Expr::Literal(date) = value? else {
                    return None;
                };
                crate::functions::date_string_input(date, zone?)
                    .err()
                    .map(|error| format!("{name}: {error}."))
            }
        }
    }

    fn visit(&mut self, expr: &Expr<'_>) {
        match expr {
            Expr::Variable("$json" | "$input" | "$itemIndex") => self.needs_sample = true,
            Expr::Variable("$run") => self.needs_run = true,
            Expr::Call(name, receiver, args) => {
                if *name == "$" {
                    self.needs_run = true;
                }
                let values = receiver.as_deref().into_iter().chain(args);
                if self.warning.is_none() {
                    self.warning = self.check_call(name, values.clone());
                }
                for child in values {
                    self.visit(child);
                }
            }
            Expr::Array(items) => items.iter().for_each(|item| self.visit(item)),
            Expr::Object(items) => items.iter().for_each(|(_, item)| self.visit(item)),
            Expr::Binary(_, left, right) | Expr::Member(left, right) => {
                self.visit(left);
                self.visit(right);
            }
            Expr::Unary(_, inner) => self.visit(inner),
            Expr::If(test, yes, no) => {
                self.visit(test);
                self.visit(yes);
                self.visit(no);
            }
            Expr::Literal(_) | Expr::Variable(_) => {}
        }
    }
}

/// Inspect every branch, including when a sample is unavailable. Preview may
/// additionally check computed patterns during the ordinary bounded evaluation.
pub fn inspect(source: &str) -> Result<Advice, ExprError> {
    inspect_in_zone(source, chrono_tz::UTC)
}

pub fn inspect_in_zone(source: &str, timezone: chrono_tz::Tz) -> Result<Advice, ExprError> {
    let mut advice = Advice {
        timezone,
        ..Default::default()
    };
    let mut check = |s: &str| {
        advice.visit(&parser::parse(s.trim())?);
        Ok(Value::Null)
    };
    if is_template(source) {
        render_with(source, check)?;
    } else {
        check(source)?;
    }
    Ok(advice)
}

/// Draft changes and standalone assistant suggestions share the same checks.
/// A malformed date call must not bypass inspection, but syntax in unrelated
/// node configuration (e.g. another template language) is outside this check.
pub fn proposal_warning(source: &str) -> Option<String> {
    proposal_warning_in_zone(source, chrono_tz::UTC)
}

pub fn proposal_warning_in_zone(source: &str, timezone: chrono_tz::Tz) -> Option<String> {
    static DATE_CALL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:formatDate|parseDate|toDateString|toTimeString|toDateTimeString|toFormat|strftime)\s*\(").unwrap()
    });
    match inspect_in_zone(source, timezone) {
        Ok(advice) => advice.warning,
        Err(_) if DATE_CALL.is_match(source) => {
            Some("Check the date expression syntax, e.g. formatDate($now, \"%Y-%m-%d\").".into())
        }
        Err(_) => None,
    }
}

pub fn preview(source: &str, scope: &Scope, advice: &mut Advice) -> Result<Value, ExprError> {
    if !advice.dynamic_format {
        return if is_template(source) {
            crate::render(source, scope)
        } else {
            crate::evaluate(source, scope)
        };
    }
    let now = chrono::Utc::now();
    let mut evaluate = |s: &str| eval::preview(s.trim(), scope, now, &mut advice.warning);
    if is_template(source) {
        render_with(source, evaluate)
    } else {
        evaluate(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_examples_are_accepted_by_chrono() {
        for entry in FORMATS.iter() {
            assert_eq!(
                entry.format_only,
                matches!(entry.code, "%H:%M:%S" | "%I:%M %p")
            );
            assert_eq!(
                pattern_warning(entry.code, false).is_some(),
                entry.parse_only,
                "{}",
                entry.code
            );
            assert_eq!(pattern_warning(entry.code, true), None);
            let input = match entry.code {
                "%::z" | "%:::z" => "+01:00",
                "%n" => "\n",
                "%t" => "\t",
                _ => &entry.example,
            };
            chrono::format::parse(
                &mut chrono::format::Parsed::new(),
                input,
                StrftimeItems::new(entry.code),
            )
            .unwrap_or_else(|e| panic!("{}: {e}", entry.code));
            if entry.pattern && !entry.format_only {
                let date = crate::date(input, Some(entry.code), chrono_tz::Europe::Berlin).unwrap();
                assert_eq!(crate::format_date(date, entry.code).unwrap(), entry.example);
            }
        }
        assert_eq!(
            crate::date("2026-03-05 14:08:09 +01", Some("%F %T %#z"), chrono_tz::UTC)
                .unwrap()
                .to_rfc3339(),
            "2026-03-05T13:08:09+00:00"
        );
    }

    #[test]
    fn checks_date_calls_in_templates_and_raw_expressions_only() {
        for bad in [
            "formatDate($now, '%FT%TZ', 'Europe/Berlin')",
            "{{ formatDate($now, '%Y', 'Bad/Zone') }}",
            "parseDate('14:08:09', '%H:%M:%S')",
            "parseDate($json.clock, '%T%.6f')",
            "formatDate($now, 42)",
            "{{ $now.format('Y-m-d') }}",
            "$json.date.toFormat('yyyy-MM-dd')",
            "{{ formatDate($json.day, '%Y' }}",
            "{{ $json.created_at.toTimeString('%T') }}",
            "toDateString()",
            "toDateTimeString($json.created_at, 'UTC', true)",
            "toDateString('2026-02-29')",
            "toTimeString($json.created_at, false)",
            "{{ $now.toDateTimeString('Europe/Berlin' }}",
            "true ? 'ok' : $json.date.toTimeString('Bad/Zone')",
        ] {
            assert!(proposal_warning(bad).is_some(), "{bad}");
        }
        for good in [
            "{{ format(123.456, 2) }}",
            "{{ formatDate($now, '%Z', 'Europe/Berlin') }}",
            "parseDate($json.day, '%F %T %#z')",
            "parseDate($json.day, '%+')",
            "parseDate($json.day, '%s')",
            "parseDate($json.day, '%G-W%V-%u')",
            "formatDate($now, $json.format)",
            "{{ 'YYYY-MM-DD' }}",
            "{{ $json.formatDate }}",
            "$now.toDateString()",
            "toTimeString($json.created_at, 'Europe/Berlin')",
            "{{ $json.created_at.toDateTimeString($json.timezone) }}",
            "'2026-07-01T22:30:45.999999Z'.toDateTimeString('Europe/Berlin')",
        ] {
            assert_eq!(proposal_warning(good), None, "{good}");
        }
        assert!(!inspect("mapBy([1], $value + $index)").unwrap().needs_sample);
        assert!(inspect("$run.input").unwrap().needs_run);
    }

    #[test]
    fn checks_literals_and_computed_patterns_without_changing_results() {
        for bad in [
            "%Q",
            "%i",
            "%L",
            "%#z",
            "%",
            "YYYY-MM-DD",
            "yyyy-MM-dd",
            "HH:mm:ss",
            "%Y-MM-DD",
        ] {
            let source = format!("{{{{ true ? 'ok' : $json.date.formatDate('{bad}') }}}}");
            let advice = inspect(&source).unwrap();
            assert!(advice.warning.is_some() && advice.needs_sample, "{bad}");
        }
        for good in [
            "report-%Y-%m",
            "%%Q",
            "%Y-%m-%dT%H:%M:%S%.6fZ",
            "literal",
            "%_m",
            "%-d",
        ] {
            assert_eq!(pattern_warning(good, false), None, "{good}");
        }
        let sample = serde_json::json!({"pattern":"YYYY-MM-DD", "zone":"Europe/Berlin"});
        let scope = Scope::bare("", &sample).item(&sample, &[], 0);
        let source = "{{ formatDate($now, $json.pattern) }}";
        let mut advice = inspect(source).unwrap();
        assert!(advice.dynamic_format && advice.warning.is_none());
        assert_eq!(preview(source, &scope, &mut advice).unwrap(), "YYYY-MM-DD");
        assert!(advice.warning.is_some());
        let source = "$now.formatDate('%FT%TZ', $json.zone)";
        let mut advice = inspect(source).unwrap();
        assert!(advice.dynamic_format && advice.warning.is_none());
        preview(source, &scope, &mut advice).unwrap();
        assert!(advice.warning.unwrap().contains("literal Z"));
    }
}
