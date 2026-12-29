use crate::functions::Function;

impl Function {
    pub fn parameters(&self) -> impl Iterator<Item = (&'static str, &'static [&'static str])> {
        let (_, args) = self.signature.split_once('(').expect("catalog signature");
        args.trim_end_matches(')')
            .split(", ")
            .filter(|s| !s.is_empty())
            .map(|label| {
                let choices: &'static [&'static str] =
                    match (self.name, label.trim_end_matches('?')) {
                        ("add" | "sub" | "plus" | "minus", "unit") => &[
                            "milliseconds",
                            "seconds",
                            "minutes",
                            "hours",
                            "days",
                            "weeks",
                            "months",
                            "years",
                            "millisecond",
                            "second",
                            "minute",
                            "hour",
                            "day",
                            "week",
                            "month",
                            "year",
                        ],
                        ("startOf", "unit") => &[
                            "day", "week", "month", "year", "days", "weeks", "months", "years",
                        ],
                        ("diff", "unit") => &["seconds", "minutes", "hours", "days"],
                        ("toUnix" | "fromUnix", "unit") => &["seconds", "milliseconds"],
                        ("hash", "algorithm") => &["sha256", "sha384", "sha512", "md5"],
                        ("hash", "encoding") => &["hex", "base64", "base64url"],
                        ("slug", "language") => &["de", "de-DE", "de-AT", "de-CH"],
                        ("uuid", "version") => &["v4", "v7"],
                        ("randomString", "characters") => {
                            &["alphanumeric", "letters", "digits", "hex"]
                        }
                        _ => &[],
                    };
                (label, choices)
            })
    }

    pub fn result_type(&self) -> &'static str {
        match self.name {
            "contains" | "startsWith" | "endsWith" | "includes" | "isEmpty" | "isNumber" => {
                "boolean"
            }
            "length" | "sum" | "toUnix" | "diff" | "randomInt" => "number",
            "avg" => "number or null",
            "keys" | "values" | "entries" | "split" => "array",
            "first" | "last" | "findBy" | "defaultIfEmpty" | "parseJson" => "JSON",
            "slice" => "text or array",
            "format" | "join" => "text",
            _ => match self.group {
                "Numbers" => "number",
                "Arrays" => "array",
                "Objects" => "object",
                _ => "text",
            },
        }
    }

    pub fn example(&self) -> String {
        let args = match self.name {
            "now" | "uuid" | "randomToken" => "",
            "range" => "0, 300, 100",
            "randomInt" => "1, 100",
            "randomString" => "6, \"digits\"",
            "today" => "\"Europe/Berlin\"",
            "add" | "plus" | "sub" | "minus" => "$now, 15, \"minutes\"",
            "startOf" => "$now, \"week\", \"Europe/Berlin\"",
            "fromUnix" => "-1, \"milliseconds\"",
            "toUnix" | "toIso" => "\"2024-02-29\"",
            "toDateString" | "toTimeString" => "$now",
            "toDateTimeString" => "$now, \"Europe/Berlin\"",
            "parseDate" => "\"05.03.2026 14:08:09\", \"%d.%m.%Y %H:%M:%S\", \"Europe/Berlin\"",
            "formatDate" => "$now, \"%Y-%m-%d\"",
            "addDays" => "$now, 1",
            "diff" => "$now, $now.sub(2, \"hours\"), \"minutes\"",
            "compact" => "[null, false, 0, null]",
            "chunk" => "[1, 2, 3], 2",
            "defaultIfEmpty" => "\"\", \"guest\"",
            "endsWith" => "\"report.csv\", \".csv\"",
            "clamp" => "15, 0, 10",
            "split" => "\"a,b\", \",\"",
            "slug" => "\"Grüße aus Köln\", \"de\"",
            "replace" => "\"hello\", \"h\", \"H\"",
            "contains" | "startsWith" => "\"hello\", \"he\"",
            "slice" => "\"hello\", 1, 3",
            "padStart" => "\"7\", 3, \"0\"",
            "toNumber" => "\"42\"",
            "min" | "max" => "2, 4",
            "map" | "sort" => "[{\"id\":1}], \"id\"",
            "filter" => "[{\"id\":1}], \"id\", 1",
            "mapBy" => "[1, 2], $value * 2",
            "filterBy" | "findBy" => "[1, 2], $value > 1",
            "includes" => "[1, 2], 2",
            "flatten" => "[[1], [2]]",
            "pick" | "omit" => "{\"a\":1}, [\"a\"]",
            "merge" => "{\"a\":1}, {\"b\":2}",
            "fromEntries" => "[{\"key\":\"a\",\"value\":1}]",
            "parseJson" => "\"[1,2]\"",
            "isNumber" => "42",
            _ => match self.group {
                "Numbers" => "3.5",
                "Arrays" => "[1, 2, 2]",
                "Objects" => "{\"a\":1}",
                _ => "\" Hello \"",
            },
        };
        format!("{}({args})", self.name)
    }

    pub fn example_result(&self) -> String {
        use crate::{Scope, evaluate_at};
        let now = chrono::DateTime::from_timestamp(1767225900, 0).unwrap();
        evaluate_at(
            &self.example(),
            &Scope::bare("", &serde_json::Value::Null),
            now,
        )
        .map(|v| v.to_string())
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompiledExpression, FUNCTIONS, Scope, evaluate, render_at};
    use serde_json::{Value, json};

    #[test]
    fn inherited_calendar_operations_cross_midnight_and_dst_without_moving_instants() {
        let mut scope = Scope::bare("", &Value::Null);
        scope.timezone = chrono_tz::Europe::Berlin;
        let now = "2026-07-01T22:30:45Z".parse().unwrap();
        let eval = |source: &str| crate::evaluate_at(source, &scope, now);
        for (expression, expected) in [
            ("$now", "2026-07-02T00:30:45+02:00"),
            ("now()", "2026-07-02T00:30:45+02:00"),
            ("$now.toIso()", "2026-07-01T22:30:45+00:00"),
            ("today()", "2026-07-02"),
            ("$now.toDateString()", "2026-07-02"),
            ("$now.toTimeString()", "00:30:45"),
            ("$now.toDateTimeString()", "2026-07-02T00:30:45"),
            ("$now.toDateString('UTC')", "2026-07-01"),
            (
                "formatDate($now, '%F %T %:z')",
                "2026-07-02 00:30:45 +02:00",
            ),
            ("$now.startOf('day')", "2026-07-02T00:00:00+02:00"),
            ("toIso('2026-07-02T00:30:45')", "2026-07-01T22:30:45+00:00"),
            (
                "parseDate('2026-07-01T18:30:45-04:00')",
                "2026-07-02T00:30:45+02:00",
            ),
            (
                "add('2026-03-28T12:00:00', 1, 'day')",
                "2026-03-29T12:00:00+02:00",
            ),
            (
                "add('2026-03-28T12:00:00', 24, 'hours')",
                "2026-03-29T13:00:00+02:00",
            ),
        ] {
            assert_eq!(eval(expression).unwrap(), expected, "{expression}");
        }
        assert_eq!(eval("mapBy([1], today())").unwrap(), json!(["2026-07-02"]));
        for expression in [
            "parseDate('2026-03-29T02:30:00')",
            "toDateTimeString('2026-10-25T02:30:00')",
            "addDays('2026-03-28T02:30:00', 1)",
        ] {
            assert!(eval(expression).is_err(), "{expression}");
        }
    }

    #[test]
    fn clock_keeps_the_offset_of_each_instant_in_a_repeated_hour() {
        let mut scope = Scope::bare("", &Value::Null);
        scope.timezone = chrono_tz::Europe::Berlin;
        let compiled = CompiledExpression::parse("[$now, now(), toIso($now)]").unwrap();
        for (hour, offset) in [("00", "+02:00"), ("01", "+01:00")] {
            let now = format!("2026-10-25T{hour}:30:00.123456789Z")
                .parse()
                .unwrap();
            let local = format!("2026-10-25T02:30:00.123456{offset}");
            let utc = format!("2026-10-25T{hour}:30:00.123456+00:00");
            assert_eq!(
                render_at("{{ $now }} / {{ now() }}", &scope, now).unwrap(),
                format!("{local} / {local}")
            );
            assert_eq!(
                compiled.evaluate_at(&scope, now).unwrap(),
                json!([local, local, utc])
            );
        }
    }

    #[test]
    fn date_strings_use_the_requested_zone_before_dropping_the_offset_and_fraction() {
        let item = json!({"created_at": "2026-07-02T00:30:45.999999+02:00"});
        let scope = Scope::bare("", &Value::Null).item(&item, &[], 0);
        let now = "2026-07-01T22:30:45.999999999Z".parse().unwrap();
        for (name, utc, berlin) in [
            ("toDateString", "2026-07-01", "2026-07-02"),
            ("toTimeString", "22:30:45", "00:30:45"),
            (
                "toDateTimeString",
                "2026-07-01T22:30:45",
                "2026-07-02T00:30:45",
            ),
        ] {
            for input in ["$now", "now()", "$json.created_at"] {
                for (args, expected) in [("", utc), ("'Europe/Berlin'", berlin)] {
                    let method = format!("{input}.{name}({args})");
                    let compiled = CompiledExpression::parse(&method).unwrap();
                    assert_eq!(
                        compiled.evaluate_at(&scope, now).unwrap(),
                        expected,
                        "{method}"
                    );
                    let separator = if args.is_empty() { "" } else { ", " };
                    let call = format!("{name}({input}{separator}{args})");
                    assert_eq!(
                        crate::evaluate_at(&call, &scope, now).unwrap(),
                        expected,
                        "{call}"
                    );
                }
            }
        }
        assert_eq!(
            render_at(
                "{{ $now.toDateString() }} {{ $now.add(2, 'hours').toTimeString() }}",
                &scope,
                now
            )
            .unwrap(),
            "2026-07-01 00:30:45"
        );
    }

    #[test]
    fn date_strings_accept_local_values_and_reject_invalid_or_ambiguous_inputs() {
        let scope = Scope::bare("", &Value::Null);
        for (source, expected) in [
            ("toDateTimeString('2024-02-29')", "2024-02-29T00:00:00"),
            (
                "'2026-03-05T13:08:09.999999'.toTimeString('Europe/Berlin')",
                "13:08:09",
            ),
            (
                "toDateString('2026-03-05T13:08:09', 'America/New_York')",
                "2026-03-05",
            ),
            (
                "'2026-03-29T01:00:00Z'.toDateTimeString('Europe/Berlin')",
                "2026-03-29T03:00:00",
            ),
            (
                "'2026-10-25T02:30:00+02:00'.toTimeString('Europe/Berlin')",
                "02:30:00",
            ),
        ] {
            assert_eq!(evaluate(source, &scope).unwrap(), expected, "{source}");
        }
        for source in [
            "toDateString()",
            "$now.toTimeString('UTC', 'extra')",
            "toDateTimeString(null)",
            "toDateString(123)",
            "$now.toTimeString(1)",
            "toTimeString('12:34:56')",
            "toDateString('2026-02-29')",
            "toDateString('2026-03-05', 'Wrong/Zone')",
            "toTimeString('2026-03-29T02:30:00', 'Europe/Berlin')",
            "toDateTimeString('2026-10-25T02:30:00.123456', 'Europe/Berlin')",
        ] {
            assert!(evaluate(source, &scope).is_err(), "{source}");
        }
    }

    #[test]
    fn clock_truncates_without_rolling_over_or_changing_supplied_values() {
        let scope = Scope::bare("", &Value::Null);
        let now = "2026-12-18T23:59:59.999999999Z".parse().unwrap();
        let instant = "2026-12-18T23:59:59.999999+00:00";
        for source in ["$now", "now()", "toIso($now)", "$now.sub(0, 'minutes')"] {
            assert_eq!(crate::evaluate_at(source, &scope, now).unwrap(), instant);
            let compiled = CompiledExpression::parse(source).unwrap();
            assert_eq!(compiled.evaluate_at(&scope, now).unwrap(), instant);
            assert_ne!(
                compiled
                    .evaluate_at(&scope, now + chrono::Duration::seconds(1))
                    .unwrap(),
                instant
            );
        }
        assert_eq!(render_at("{{ [$now, now(), today(), today('Europe/Berlin'), $now.sub(15, 'minutes'), mapBy([1], now())] }}", &scope, now).unwrap(),
            json!([instant,instant,"2026-12-18","2026-12-19","2026-12-18T23:44:59.999999+00:00",[instant]]));
        assert_eq!(
            render_at(
                "{{ toIso(parseDate('2026-12-18T23:59:59.123456789Z')) }}",
                &scope,
                now
            )
            .unwrap(),
            "2026-12-18T23:59:59.123456789+00:00"
        );
    }

    #[test]
    fn date_shift_aliases() {
        let scope = Scope::bare("", &Value::Null);
        let now = "2026-01-01T00:05:00Z".parse().unwrap();
        let eval = |s: &str| crate::evaluate_at(s, &scope, now);
        for name in ["sub", "minus"] {
            assert_eq!(
                eval(&format!("$now.{name}(15,'minutes')")).unwrap(),
                "2025-12-31T23:50:00+00:00"
            );
            assert_eq!(
                eval(&format!("{name}('2024-03-31',1,'month')")).unwrap(),
                "2024-02-29T00:00:00+00:00"
            );
            for args in [
                "1.5,'days'",
                "1,'bad'",
                "1,'day','Bad/Zone'",
                "9007199254740991,'years'",
            ] {
                assert!(eval(&format!("$now.{name}({args})")).is_err());
            }
            assert!(
                eval(&format!(
                    "{name}('2026-03-30T02:30:00',1,'day','Europe/Berlin')"
                ))
                .is_err()
            );
        }
        for unit in [
            "milliseconds",
            "seconds",
            "minutes",
            "hours",
            "days",
            "weeks",
            "months",
            "years",
        ] {
            for n in [-1, 0, 1] {
                let expected = eval(&format!("add($now,{},'{unit}')", -n)).unwrap();
                for (name, amount) in [("sub", n), ("minus", n), ("plus", -n)] {
                    assert_eq!(
                        eval(&format!("{name}($now,{amount},'{unit}')")).unwrap(),
                        expected
                    );
                    assert_eq!(
                        eval(&format!("$now.{name}({amount},'{unit}')")).unwrap(),
                        expected
                    );
                }
            }
        }
        assert_eq!(
            eval("$now.minus(1,'day').startOf('day').plus(1,'hour')").unwrap(),
            "2025-12-31T01:00:00+00:00"
        );
    }

    #[test]
    fn examples_and_clock() {
        for f in FUNCTIONS {
            assert!(!f.example_result().is_empty(), "{}", f.example());
        }
        let now = "2026-01-01T00:05:00Z".parse().unwrap();
        let scope = Scope::bare("", &Value::Null);
        let compiled = CompiledExpression::parse("$now.add(-15, 'minutes')").unwrap();
        assert_eq!(
            compiled.evaluate_at(&scope, now).unwrap(),
            "2025-12-31T23:50:00+00:00"
        );
        assert_ne!(
            compiled
                .evaluate_at(&scope, now + chrono::Duration::days(1))
                .unwrap(),
            compiled.evaluate_at(&scope, now).unwrap()
        );
        assert_eq!(render_at("{{ $now }} {{ now() }} {{ today() }} {{ diff($now, now()) }} {{ add($now,-15,'minutes') }}",&scope,now).unwrap(),"2026-01-01T00:05:00+00:00 2026-01-01T00:05:00+00:00 2026-01-01 0 2025-12-31T23:50:00+00:00");
        assert_eq!(
            render_at("{{ mapBy([1,2], diff($now, now())) }}", &scope, now).unwrap(),
            json!([0, 0])
        );
    }

    #[test]
    fn chunk_accounts_for_added_wrappers_before_copying() {
        // 10,000 strings of 100 bytes fit; wrapping each in an array would exceed 1 MiB.
        let rows = Value::Array(vec![Value::String("x".repeat(100)); 10_000]);
        let args = [rows, json!(1)];
        assert!(crate::value_size(&args[0]).is_ok());
        assert_eq!(
            crate::functions::call("chunk", &args, chrono::Utc::now()).unwrap_err(),
            crate::ExprError::Limit("chunk output size")
        );
    }

    #[test]
    fn date_and_helper_edges() {
        let scope = Scope::bare("", &Value::Null);
        for (expr, expected) in [
            (
                "add('2026-03-28T12:00:00+01:00',1,'day','Europe/Berlin')",
                "2026-03-29T12:00:00+02:00",
            ),
            (
                "add('2026-03-28T12:00:00+01:00',24,'hours','Europe/Berlin')",
                "2026-03-29T13:00:00+02:00",
            ),
            ("add('2024-01-31',1,'month')", "2024-02-29T00:00:00+00:00"),
            ("add('2024-02-29',-1,'years')", "2023-02-28T00:00:00+00:00"),
            ("startOf('2026-01-01','week')", "2025-12-29T00:00:00+00:00"),
        ] {
            assert_eq!(evaluate(expr, &scope).unwrap(), expected);
        }
        assert_eq!(
            evaluate("fromUnix(-1,'milliseconds').toUnix()", &scope).unwrap(),
            -1
        );
        assert_eq!(
            evaluate("compact([null,false,0,'',0]).chunk(3)", &scope).unwrap(),
            json!([[false, 0, ""], [0]])
        );
        assert_eq!(
            evaluate(
                "mapBy([false,0,' ',null,[],{}], defaultIfEmpty($value,1))",
                &scope
            )
            .unwrap(),
            json!([false, 0, " ", 1, 1, 1])
        );
        assert_eq!(
            evaluate("['A'.endsWith('a'),clamp(4,1,3),chunk([],1)]", &scope).unwrap(),
            json!([false, 3, []])
        );
        for expr in [
            "add('2026-03-28T02:30:00',1,'day','Europe/Berlin')",
            "add('2026-10-24T02:30:00',1,'day','Europe/Berlin')",
            "startOf($now,'minute')",
            "add($now,9007199254740991,'hours')",
            "fromUnix(9007199254740992)",
            "chunk([],0)",
            "chunk([],1.1)",
            "clamp(1,2,1)",
            "endsWith(1,'x')",
        ] {
            assert!(evaluate(expr, &scope).is_err(), "{expr}");
        }
    }
}
