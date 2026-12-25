// Shared by the Internal Table and database tests: both must group rows exactly
// as `wormation_expr` evaluates them.

pub const GROUP_EXPRESSIONS: &[&str] = &[
    "{{ $json.name.upper() }}",
    "{{ $json.name.lower() }}",
    "{{ $json.name.trim() }}",
    "{{ $json.name.trim().upper() + \"!\" }}",
    "{{ $json.name + \"/\" + $json.name }}",
    "{{ $json.name.contains(\"a\") }}",
    "{{ $json.name.contains(\"\") }}",
    "{{ contains($json.name, \"ß\") }}",
    "{{ $json.name.startsWith(\"a\") }}",
    "{{ $json.name.endsWith(\" \") }}",
    "{{ $json.name == \"a\" }}",
    "{{ $json.name != \"a\" }}",
    "{{ $json.name > \"a\" }}",
    "{{ $json.name <= \"Z\" }}",
    "{{ $json.name == null }}",
    "{{ $json.name.isEmpty() }}",
    "{{ $json.name.upper().isEmpty() }}",
    "{{ $json.name.defaultIfEmpty(\"none\") }}",
    "{{ $json.name.trim().defaultIfEmpty(\"blank\") }}",
    "{{ $json.name ?? \"missing\" }}",
    "{{ $json.name.upper() ?? \"missing\" }}",
    "{{ $json.name.toString() }}",
    "{{ $json.total >= 100 ? \"Large\" : \"Small\" }}",
    "{{ floor($json.total / 50) * 50 }}",
    "{{ round($json.total) }}",
    "{{ round(0 - $json.total) }}",
    "{{ ceil($json.total) }}",
    "{{ abs(-$json.total) }}",
    "{{ $json.total / $json.qty }}",
    "{{ $json.total * 0.1 }}",
    "{{ $json.qty + 1 - 2 * 3 }}",
    "{{ ($json.qty ?? 0) > 1 }}",
    "{{ $json.qty == 0 }}",
    "{{ $json.qty == $json.total }}",
    "{{ $json.qty.isEmpty() }}",
    "{{ $json.qty.defaultIfEmpty(-1) }}",
    "{{ 1 / $json.qty ?? 7 }}",
    "{{ !$json.paid }}",
    "{{ $json.paid && $json.qty > 1 }}",
    "{{ $json.paid || $json.qty == 0 }}",
    "{{ $json.paid ? \"paid\" : \"open\" }}",
    "{{ $json.paid.toString() }}",
    "{{ $json.paid == null ? \"unknown\" : $json.name }}",
    "{{ $json.paid ? $json.total : null }}",
    "{{ $json.payload.tag.upper() }}",
    "{{ $json.payload.items * 2 }}",
    "{{ $json.payload[\"deep key\"][1] == \"x\" }}",
    "{{ $json.payload.flag == true }}",
    "{{ $json.payload.missing ?? \"no\" }}",
    "{{ $json.created.formatDate(\"%H\") }}",
    "{{ $json.created.formatDate(\"%u\") }}",
    "{{ $json.created.formatDate(\"%m\") }}",
    "{{ $json.created.formatDate(\"%Y-%m-%d %H:%M\") }}",
    "{{ $json.created.formatDate(\"%G-W%V\") }}",
    "{{ $json.created.formatDate(\"%H\", \"America/New_York\") }}",
    "{{ $json.created.formatDate(\"%d.%m. %H\", \"Asia/Kolkata\") }}",
    "{{ $json.created.startOf(\"day\") }}",
    "{{ $json.created.startOf(\"week\") }}",
    "{{ $json.created.startOf(\"month\") }}",
    "{{ $json.created.startOf(\"year\") }}",
    "{{ $json.created.startOf(\"week\").formatDate(\"%d.%m.\") }}",
    "{{ $json.placed.formatDate(\"%H\") }}",
    "{{ $json.placed.formatDate(\"%Y %u %G %V %M\") }}",
    "{{ $json.placed.startOf(\"week\") }}",
    "{{ $json.day.formatDate(\"%u\") }}",
    "{{ $json.day.formatDate(\"%H\") }}",
    "{{ $json.day.startOf(\"month\") }}",
    "{{ $json.created.formatDate(\"%H\") < \"12\" ? \"AM\" : \"PM\" }}",
    "{{ $json.name + $json.created.formatDate(\"%H\") }}",
];

/// `created` is an instant in UTC, `placed` a local time without an offset.
pub fn group_rows() -> Vec<serde_json::Value> {
    let row = |name: Option<&str>,
               total: Option<f64>,
               qty: Option<i64>,
               paid: Option<bool>,
               created: Option<&str>,
               placed: Option<&str>,
               day: Option<&str>,
               payload: serde_json::Value| {
        serde_json::json!({
            "name": name, "total": total, "qty": qty, "paid": paid,
            "created": created, "placed": placed, "day": day, "payload": payload,
        })
    };
    let json = |text: &str| serde_json::from_str(text).unwrap();
    vec![
        // Both sides of the spring change in Berlin, and both 02:30 in autumn.
        row(
            Some("a"),
            Some(100.0),
            Some(1),
            Some(true),
            Some("2026-03-29T00:59:00Z"),
            Some("2026-03-29T01:59:00"),
            Some("2026-03-29"),
            json(r#"{"tag":"x","items":2,"deep key":["y","x"],"flag":true}"#),
        ),
        row(
            Some("A"),
            Some(99.99),
            Some(3),
            Some(false),
            Some("2026-03-29T01:00:00Z"),
            Some("2026-03-29T03:00:00"),
            Some("2026-03-30"),
            json(r#"{"tag":"X","items":2.5,"flag":false}"#),
        ),
        row(
            Some("a "),
            Some(0.5),
            Some(0),
            None,
            Some("2026-10-25T00:30:00Z"),
            Some("2026-10-25T04:30:00"),
            Some("2026-10-25"),
            json(r#"{"tag":null,"items":null}"#),
        ),
        row(
            Some(" a"),
            Some(-0.5),
            Some(2),
            Some(true),
            Some("2026-10-25T01:30:00Z"),
            Some("2026-10-25T23:59:59"),
            None,
            json("{}"),
        ),
        row(
            Some("ä"),
            Some(2.5),
            Some(-4),
            Some(true),
            Some("2026-12-31T23:30:00Z"),
            Some("2027-01-01T00:30:00"),
            Some("2027-01-01"),
            json(r#"{"tag":"ärger","deep key":["x"]}"#),
        ),
        row(
            Some("Straße"),
            Some(150.25),
            Some(1),
            Some(false),
            Some("2024-12-30T12:00:00Z"),
            Some("2024-12-30T12:00:00"),
            Some("2024-12-30"),
            json(r#"{"tag":"a'b\"c"}"#),
        ),
        row(
            Some("\u{a0}\tÉcole\n"),
            Some(150.0),
            Some(1),
            Some(true),
            Some("2021-01-03T23:30:00Z"),
            Some("2021-01-04T00:30:00"),
            Some("2021-01-03"),
            json(r#"{"items":-1}"#),
        ),
        row(
            Some("日本"),
            None,
            Some(5),
            Some(true),
            Some("2026-06-01T07:15:00Z"),
            Some("2026-06-01T09:15:00"),
            Some("2026-06-01"),
            json("{}"),
        ),
        row(
            Some("'; DROP TABLE x; --"),
            Some(49.0),
            None,
            Some(false),
            Some("2026-06-01T12:30:00Z"),
            Some("2026-06-01T14:30:00"),
            Some("2026-06-01"),
            json("{}"),
        ),
        row(
            Some(""),
            Some(0.0),
            Some(0),
            Some(true),
            None,
            None,
            None,
            json("{}"),
        ),
        row(
            None,
            None,
            None,
            None,
            Some("2026-06-02T12:45:00Z"),
            Some("2026-06-02T14:45:00"),
            Some("2026-06-02"),
            json("{}"),
        ),
    ]
}

/// Count each group by its JSON value. A failed evaluation belongs to `(empty)`.
pub fn expected_groups(
    template: &str,
    timezone: wormation_dashboards::Tz,
) -> std::collections::BTreeMap<String, u64> {
    let mut groups = std::collections::BTreeMap::new();
    for row in group_rows() {
        let mut scope = wormation_expr::Scope::bare("test", &serde_json::Value::Null);
        scope.json = &row;
        scope.timezone = timezone;
        let mut value = wormation_expr::evaluate(template.trim_matches(['{', '}', ' ']), &scope)
            .unwrap_or_default();
        // Groups by day show the date instead of its midnight.
        if let Some(text) = value.as_str()
            && text.len() == 25
            && text.contains("T00:00:00")
        {
            value = text[..10].into();
        }
        wormation_expr::normalize_whole_number(&mut value);
        *groups.entry(value.to_string()).or_default() += 1;
    }
    groups
}

/// The same map from a grouped table panel, without the added empty hours or weekdays.
pub fn actual_groups(
    result: &wormation_dashboards::QueryResult,
) -> std::collections::BTreeMap<String, u64> {
    result
        .rows
        .iter()
        .map(|row| {
            (
                row[0].to_string(),
                row[1].as_str().unwrap().parse().unwrap(),
            )
        })
        .filter(|(_, count)| *count > 0)
        .collect()
}
