use std::collections::BTreeMap;

use serde_json::{Value, json};
use wormation_expr::{ExprError, Scope, evaluate, referenced_nodes, render};

#[test]
fn slug_preserves_words_and_expands_german_letters_only_on_request() {
    for (title, language, default, german) in [
        (
            "  Grüße aus Köln!  ",
            "de",
            "grüße-aus-köln",
            "gruesse-aus-koeln",
        ),
        (
            "Äpfel, Öl & Übermut",
            "de-DE",
            "äpfel-öl-übermut",
            "aepfel-oel-uebermut",
        ),
        ("GROẞE STRAẞE", "DE-at", "große-straße", "grosse-strasse"),
        (
            "MüllerStraße 42",
            "de-CH",
            "müller-straße-42",
            "mueller-strasse-42",
        ),
        (
            "Café / 東京 — München",
            "DE",
            "café-東京-münchen",
            "café-東京-muenchen",
        ),
        ("ÖL fooÄpfel", "de", "öl-foo-äpfel", "oel-foo-aepfel"),
        (
            "a\u{308}o\u{308}u\u{308} A\u{308}O\u{308}U\u{308}",
            "de",
            "a-o-u-a-o-u",
            "aeoeue-aeoeue",
        ),
        ("Mu\u{308}ller", "de", "mu-ller", "mueller"),
        ("--- 🎉 ---", "de", "", ""),
        ("", "de", "", ""),
    ] {
        let item = json!({ "title": title, "language": language });
        let scope =
            Scope::bare("fixture", &Value::Null).item(&item, std::slice::from_ref(&item), 0);
        for expression in ["slug($json.title)", "$json.title.slug()"] {
            assert_eq!(evaluate(expression, &scope).unwrap(), default, "{title}");
        }
        for expression in [
            "slug($json.title, $json.language)",
            "$json.title.slug($json.language)",
        ] {
            assert_eq!(evaluate(expression, &scope).unwrap(), german, "{title}");
        }
    }
}

#[test]
fn slug_rejects_bad_arguments_and_respects_budgets() {
    let item = json!({"large": "aB".repeat(400_000), "spaces": " ".repeat(500_000)});
    let scope = Scope::bare("fixture", &Value::Null).item(&item, std::slice::from_ref(&item), 0);
    for expression in ["slug()", "slug('X', 'de', '-')", "slug(null)", "slug(42)"] {
        assert!(evaluate(expression, &scope).is_err(), "{expression}");
    }
    for language in [
        "null",
        "42",
        "''",
        "'fr'",
        "'deutsch'",
        "'de-'",
        "'de-DE-x'",
        "'de-12'",
        "'de_AT'",
        "'de-ä'",
    ] {
        let error = evaluate(&format!("slug('X', {language})"), &scope).unwrap_err();
        assert!(error.to_string().contains("de-AT"), "{error}");
    }
    assert_eq!(
        evaluate("slug($json.large)", &scope),
        Err(ExprError::Limit("value size"))
    );
    assert_eq!(
        evaluate("mapBy(range(1, 25), slug($json.spaces, 'de'))", &scope),
        Err(ExprError::Limit("evaluation size"))
    );
}

#[test]
fn evaluates_literals_operators_and_library() {
    let item = json!({"price": 7, "name": "  Ada  ", "which": "price"});
    let scope = Scope::bare("fixture", &Value::Null).item(&item, std::slice::from_ref(&item), 0);
    for (expression, expected) in [
        ("2 + 3 * 4", json!(14)),
        ("(2 + 3) * 4", json!(20)),
        ("-7 % 4", json!(-3)),
        ("1e2 / +5", json!(20)),
        ("$json[$json.which] == 7 ? 'yes' : 'no'", json!("yes")),
        ("false && unknown()", json!(false)),
        ("true || unknown()", json!(true)),
        ("null ?? false ? 'wrong' : 'right'", json!("right")),
        ("!null && 3 >= 2 && 2 != 1", json!(true)),
        ("9007199254740993 > 9007199254740992.0", json!(true)),
        ("{kind: 'test', values: [1, null]}.values[1]", Value::Null),
        ("$json.name.trim().upper()", json!("ADA")),
        ("lower('HELLO')", json!("hello")),
        ("split('a,b', ',')", json!(["a", "b"])),
        ("replace('banana', 'a', 'o')", json!("bonono")),
        (
            "contains('abc', 'b') && startsWith('abc', 'a')",
            json!(true),
        ),
        ("slice('ébac', -3, -1)", json!("ba")),
        ("padStart('9', 3, '0')", json!("009")),
        ("urlEncode('a b+c')", json!("a%20b%2Bc")),
        (
            r#"escapeHtml('<a href="x">Zoë & \'co\'</a>')"#,
            json!("&lt;a href=&quot;x&quot;&gt;Zoë &amp; &#39;co&#39;&lt;/a&gt;"),
        ),
        ("base64('abc')", json!("YWJj")),
        (
            "hash('abc', 'md5')",
            json!("900150983cd24fb0d6963f7d28e17f72"),
        ),
        (
            "hash('abc')",
            json!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
        ),
        ("abs(round(-2.6)) + floor(1.8) + ceil(0.1)", json!(5)),
        ("max([1, 5]) - min(3, 5)", json!(2)),
        ("format(toNumber('4.0'), 2)", json!("4.00")),
        ("first([])", Value::Null),
        ("last([3, 1])", json!(1)),
        ("join(flatten([[1], [2, 3]]), '-')", json!("1-2-3")),
        ("map([{x:1},{x:2}], 'x')", json!([1, 2])),
        ("filter([{x:1},{x:2}], 'x', 2)", json!([{"x": 2}])),
        ("sum([1, 2, 3]) + avg([2,4])", json!(9)),
        ("sort(unique([3,1,1,2]))", json!([1, 2, 3])),
        ("includes([1,2], 2)", json!(true)),
        ("length(keys({a:1, b:2}))", json!(2)),
        ("values({a:1})", json!([1])),
        ("pick(merge({a:1}, {b:2, a:3}), ['a'])", json!({"a": 3})),
        ("omit({a:1, b:2}, ['b'])", json!({"a": 1})),
        (
            "formatDate('2026-07-01T22:30:00Z', '%Y-%m-%d', 'Europe/Berlin')",
            json!("2026-07-02"),
        ),
        (
            "addDays(parseDate('30/03/2024', '%d/%m/%Y', 'Europe/Berlin'), 2, 'Europe/Berlin')",
            json!("2024-04-01T00:00:00+02:00"),
        ),
        ("diff('2026-12-10', '2026-12-09', 'hours')", json!(24)),
        (
            "toIso('2026-12-10T01:00:00+01:00')",
            json!("2026-12-10T00:00:00+00:00"),
        ),
        ("isEmpty({}) && isNumber(3) && !isNumber('3')", json!(true)),
        ("toString(parseJson(toJson([1,2])))", json!("[1,2]")),
    ] {
        assert_eq!(
            evaluate(expression, &scope).unwrap(),
            expected,
            "{expression}"
        );
    }
    assert!(uuid::Uuid::parse_str(evaluate("uuid()", &scope).unwrap().as_str().unwrap()).is_ok());
    assert!(
        chrono::DateTime::parse_from_rfc3339(evaluate("now()", &scope).unwrap().as_str().unwrap())
            .is_ok()
    );
    assert!(
        chrono::NaiveDate::parse_from_str(
            evaluate("today()", &scope).unwrap().as_str().unwrap(),
            "%Y-%m-%d"
        )
        .is_ok()
    );
    assert_eq!(
        render("value: {{ {a: '}}', b: 4} }}!", &scope).unwrap(),
        json!("value: {\"a\":\"}}\",\"b\":4}!")
    );
}

#[test]
fn bounds_expression_size_nesting_and_output_growth() {
    let scope = Scope::bare("fixture", &Value::Null);
    for expression in [
        format!("{}1{}", "(".repeat(60), ")".repeat(60)),
        "1 + ".repeat(512),
        "padStart('x', 2000000)".to_owned(),
        "replace(padStart('x', 200000, 'a'), 'a', '0123456789')".to_owned(),
    ] {
        assert!(
            matches!(evaluate(&expression, &scope), Err(ExprError::Limit(_))),
            "{expression}"
        );
    }
    assert!(evaluate("4 / 0", &scope).is_err());
    assert!(evaluate("constructor.constructor('x')", &scope).is_err());
    assert!(evaluate("formatDate('2026-12-10', '%Q')", &scope).is_err());
}

#[test]
fn evaluates_scoped_collection_functions_with_one_work_budget() {
    let item = json!({
        "factor": 10,
        "lines": [{"active": true, "unit price": 4}, {"active": false, "unit price": 9}],
        "large": vec![0; 1_000],
    });
    let scope = Scope::bare("fixture", &Value::Null).item(&item, std::slice::from_ref(&item), 3);
    for (expression, expected) in [
        (
            r#"sum($json.lines.filterBy($value.active).mapBy($value["unit price"] * $json.factor))"#,
            json!(40),
        ),
        (
            "mapBy([[1, 2], [3]], {outer: $index, inner: mapBy($value, $value + $index + $itemIndex)})",
            json!([{"outer": 0, "inner": [4, 6]}, {"outer": 1, "inner": [6]}]),
        ),
        ("[7, 'bad'].findBy($value + 1 == 8)", json!(7)),
        ("findBy([1, 2], $value == 4)", Value::Null),
        ("filterBy([], $value.active)", json!([])),
    ] {
        assert_eq!(
            evaluate(expression, &scope).unwrap(),
            expected,
            "{expression}"
        );
    }
    for expression in [
        "filterBy([1], $value)",
        "$value.active",
        "$index",
        "mapBy(null, $value)",
    ] {
        assert!(
            matches!(evaluate(expression, &scope), Err(ExprError::Evaluation(_))),
            "{expression}"
        );
    }
    for expression in [
        "mapBy($json.large, $index)",
        "mapBy($json.large, mapBy([1, 2], $index))",
    ] {
        assert!(
            matches!(evaluate(expression, &scope), Err(ExprError::Limit(_))),
            "{expression}"
        );
    }
    assert!(matches!(
        evaluate("mapBy([1, 2], padStart('x', 600000))", &scope),
        Err(ExprError::Limit(_))
    ));
    assert!(
        referenced_nodes(&json!(
            "{{ mapBy($json.lines, $value.active ? $('prices').first() : null) }}"
        ))
        .contains("prices")
    );
    let literal = "Hello {{ $json.name }}\n\"quoted\"";
    let encoded = format!("{{{{ ({}) }}}}", json!(literal));
    assert_eq!(render(&encoded, &scope).unwrap(), json!(literal));
    assert!(referenced_nodes(&json!(encoded)).is_empty());
}

#[test]
fn resolves_bounded_node_outputs_by_id_and_position() {
    let config = json!({"assignments": [{"value": "{{ $('prices').item.amount + first($('fees').all()).amount }}"}]});
    let nodes = referenced_nodes(&config);
    assert_eq!(nodes.into_iter().collect::<Vec<_>>(), ["fees", "prices"]);
    let outputs = BTreeMap::from([
        (
            "prices".into(),
            vec![json!({"amount": 5}), json!({"amount": 10})],
        ),
        ("fees".into(), vec![json!({"amount": 2})]),
    ]);
    let mut scope = Scope::bare("fixture", &Value::Null).item(&Value::Null, &[], 1);
    scope.node_outputs = Some(&outputs);
    assert_eq!(
        evaluate(
            "$('prices').item.amount + first($('fees').all()).amount",
            &scope
        )
        .unwrap(),
        json!(12)
    );
    assert!(evaluate("$($json.node).item", &scope).is_err());
    assert!(evaluate("$('future').item", &scope).is_err());
}

#[test]
fn converts_between_objects_and_arrays() {
    let models = json!({
        "liquid/d1": {"id": "liquid/d1"},
        "levanto/sage-v1.4": {"id": "levanto/sage-v1.4", "tags": [1, null]},
    });
    let json = json!({
        "models": models,
        "list": [{"id": "b", "n": 1}, {"id": "a", "n": 2}],
        "large": "x".repeat(600_000),
    });
    let scope = Scope {
        json: &json,
        ..Scope::bare("fixture", &Value::Null)
    };
    for (expression, expected) in [
        (
            "entries({b: null, a: [1]})",
            json!([{"key": "a", "value": [1]}, {"key": "b", "value": null}]),
        ),
        ("{a: 1}.entries()", json!([{"key": "a", "value": 1}])),
        ("entries({})", json!([])),
        ("fromEntries([])", json!({})),
        (
            r#"[{"key": "a.b", "value": null, "extra": 1}].fromEntries()"#,
            json!({"a.b": null}),
        ),
        (
            r#"fromEntries([{"key": "a", "value": 1}, {"key": "a", "value": 2}])"#,
            json!({"a": 2}),
        ),
        ("fromEntries(entries($json.models))", models.clone()),
        // Recipes from the documentation.
        (
            "$json.models.values()",
            json!([{"id": "levanto/sage-v1.4", "tags": [1, null]}, {"id": "liquid/d1"}]),
        ),
        (
            r#"mapBy(entries($json.models), merge($value.value, {"key": $value.key}))"#,
            json!([
                {"id": "levanto/sage-v1.4", "tags": [1, null], "key": "levanto/sage-v1.4"},
                {"id": "liquid/d1", "key": "liquid/d1"},
            ]),
        ),
        (
            r#"fromEntries(mapBy($json.list, {"key": $value.id, "value": $value}))"#,
            json!({"a": {"id": "a", "n": 2}, "b": {"id": "b", "n": 1}}),
        ),
    ] {
        assert_eq!(
            evaluate(expression, &scope).unwrap_or_else(|error| panic!("{expression}: {error}")),
            expected,
            "{expression}"
        );
    }
    for expression in [
        "entries([1])",
        "entries(null)",
        "fromEntries({a: 1})",
        "fromEntries([1])",
        r#"fromEntries([{"key": 1, "value": 1}])"#,
        r#"fromEntries([{"key": "a"}])"#,
        r#"fromEntries([{"value": 1}])"#,
    ] {
        assert!(
            matches!(evaluate(expression, &scope), Err(ExprError::Evaluation(_))),
            "{expression}"
        );
    }
    let keys = |count: usize| -> Value {
        (0..count)
            .map(|id| (id.to_string(), Value::Null))
            .collect::<serde_json::Map<_, _>>()
            .into()
    };
    for (count, ok) in [(10_000, true), (10_001, false)] {
        let json = json!({"many": keys(count)});
        let scope = Scope {
            json: &json,
            ..Scope::bare("fixture", &Value::Null)
        };
        let result = evaluate("entries($json.many)", &scope);
        assert_eq!(result.is_ok(), ok, "{count}: {:?}", result.err());
    }
    assert!(matches!(
        evaluate(
            "fromEntries([{key: 'a', value: $json.large}, {key: 'b', value: $json.large}])",
            &scope
        ),
        Err(ExprError::Limit(_))
    ));
}

#[test]
fn ranges_include_a_reached_end_and_fail_before_allocating() {
    let scope = Scope::bare("fixture", &Value::Null);
    for (expression, expected) in [
        ("range(1, 5)", json!([1, 2, 3, 4, 5])),
        ("range(5, 1, -2)", json!([5, 3, 1])),
        ("range(0, 249, 100)", json!([0, 100, 200])),
        ("range(3, 3)", json!([3])),
        ("range(3, 3, -1)", json!([3])),
        ("range(-2, 1.0)", json!([-2, -1, 0, 1])),
        ("0.range(2)", json!([0, 1, 2])),
        (
            "range(9007199254740990, 9007199254740991)",
            json!([9_007_199_254_740_990_i64, 9_007_199_254_740_991_i64]),
        ),
        ("range(1, 10000).length", json!(10_000)),
        ("sum(range(1, 100).mapBy($value * 2))", json!(10_100)),
    ] {
        assert_eq!(
            evaluate(expression, &scope).unwrap(),
            expected,
            "{expression}"
        );
    }
    for expression in [
        "range(1, 10001)",
        "range(-9007199254740991, 9007199254740991)",
        "range(9007199254740991, -9007199254740991, -1)",
        "range(1, 100).mapBy(range(1, 10000))",
    ] {
        assert!(
            matches!(evaluate(expression, &scope), Err(ExprError::Limit(_))),
            "{expression}"
        );
    }
    for (expression, message) in [
        ("range(1, 5, 0)", "must not be 0"),
        ("range(5, 1)", "negative step"),
        ("range(1, 5, -1)", "negative step"),
        ("range(1, 9007199254740992)", "safe JSON integer"),
        ("range(1, 2.5)", "expected an integer"),
        ("range('1', 2)", "expected a number"),
        ("range(1)", "wrong number of arguments"),
    ] {
        let error = evaluate(expression, &scope).unwrap_err().to_string();
        assert!(error.contains(message), "{expression}: {error}");
    }
}

#[test]
fn hashes_match_published_vectors_in_each_encoding() {
    let scope = Scope::bare("fixture", &Value::Null);
    // FIPS 180-4 example message "abc".
    let sha384 = "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed\
                  8086072ba1e7cc2358baeca134c825a7";
    let sha512 = "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
                  2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f";
    for (expression, expected) in [
        ("hash('abc', 'sha384')", sha384),
        ("hash('abc', 'sha512')", sha512),
        ("'abc'.hash('sha512', 'hex')", sha512),
        (
            "hash('abc', 'sha384', 'base64')",
            "ywB1P0WjXou1oD1pmsZQBycsMqsO3tFjGotgWkP/W+2AhgcroefMI1i67KE0yCWn",
        ),
        (
            "hash('abc', 'sha384', 'base64url')",
            "ywB1P0WjXou1oD1pmsZQBycsMqsO3tFjGotgWkP_W-2AhgcroefMI1i67KE0yCWn",
        ),
        (
            "hash('abc', 'sha512', 'base64')",
            "3a81oZNherrMQXNJriBBMRLm+k6JqX6iCp7u5ktV05ohkpkqJ0/BqDa6PCOj/uu9RU1EI2Q86A4qmslPpUyknw==",
        ),
        (
            "hash('abc', 'sha512', 'base64url')",
            "3a81oZNherrMQXNJriBBMRLm-k6JqX6iCp7u5ktV05ohkpkqJ0_BqDa6PCOj_uu9RU1EI2Q86A4qmslPpUyknw",
        ),
        (
            "hash('abc')",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        ("hash('abc', 'md5')", "900150983cd24fb0d6963f7d28e17f72"),
    ] {
        assert_eq!(
            evaluate(expression, &scope).unwrap(),
            expected,
            "{expression}"
        );
    }
    for (expression, message) in [
        ("hash('abc', 'sha1')", "sha256, sha384, sha512 or md5"),
        (
            "hash('abc', 'sha256', 'latin1')",
            "hex, base64 or base64url",
        ),
    ] {
        let error = evaluate(expression, &scope).unwrap_err().to_string();
        assert!(error.contains(message), "{expression}: {error}");
    }
}

#[test]
fn random_values_respect_their_bounds_and_change_on_every_call() {
    let scope = Scope::bare("fixture", &Value::Null);
    let text = |expression: &str| {
        let value = evaluate(expression, &scope).unwrap();
        value.as_str().unwrap().to_owned()
    };
    for (expression, version) in [("uuid()", 4), ("uuid('v4')", 4), ("uuid('v7')", 7)] {
        let id = uuid::Uuid::parse_str(&text(expression)).unwrap();
        assert_eq!(id.get_version_num(), version, "{expression}");
    }
    for (characters, allowed) in [
        ("'letters'", char::is_ascii_alphabetic as fn(&char) -> bool),
        ("'digits'", char::is_ascii_digit),
        ("'alphanumeric'", char::is_ascii_alphanumeric),
        ("'hex'", |c| matches!(c, '0'..='9' | 'a'..='f')),
    ] {
        let value = text(&format!("randomString(1024, {characters})"));
        assert_eq!(value.len(), 1024);
        assert!(value.chars().all(|c| allowed(&c)), "{characters}");
    }
    assert_eq!(text("randomString(1)").len(), 1);
    for (expression, length) in [
        ("randomToken()", 43),
        ("randomToken(16)", 22),
        ("randomToken(128)", 171),
    ] {
        let value = text(expression);
        assert_eq!(value.len(), length);
        assert!(
            value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
        );
    }
    // Every value of a small range appears: a miss has odds below 1e-17.
    let rolls = evaluate(
        "unique(range(1, 150).mapBy(randomInt(-1, 2))).sort()",
        &scope,
    );
    assert_eq!(rolls.unwrap(), json!([-1, 0, 1, 2]));
    assert_eq!(evaluate("randomInt(7, 7)", &scope).unwrap(), 7);
    assert!(
        evaluate("randomInt(-9007199254740991, 9007199254740991)", &scope)
            .unwrap()
            .is_i64()
    );
    for call in ["uuid()", "uuid('v7')", "randomString(32)", "randomToken()"] {
        assert_eq!(
            evaluate(&format!("{call} != {call}"), &scope).unwrap(),
            true,
            "{call}"
        );
    }
    for (expression, message) in [
        ("uuid('v1')", "v4 or v7"),
        ("uuid(4)", "expected text"),
        ("randomInt(2, 1)", "min must not exceed max"),
        ("randomInt(1)", "wrong number of arguments"),
        ("randomInt(0.5, 2)", "expected an integer"),
        ("randomInt(0, 9007199254740992)", "safe JSON integer"),
        ("randomString(0)", "from 1 to 1,024"),
        ("randomString(1025)", "from 1 to 1,024"),
        (
            "randomString(6, 'emoji')",
            "alphanumeric, letters, digits or hex",
        ),
        ("randomToken(15)", "from 16 to 128"),
        ("randomToken(129)", "from 16 to 128"),
    ] {
        let error = evaluate(expression, &scope).unwrap_err().to_string();
        assert!(error.contains(message), "{expression}: {error}");
    }
}
