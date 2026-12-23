use std::collections::BTreeMap;

use serde_json::{Value, json};
use wormation_expr::{ExprError, Scope, evaluate, referenced_nodes, render};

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
