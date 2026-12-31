use serde_json::json;
use wormation_app::flows::{Patch, default_definition};
use wormation_assistant::{Purpose, Request, code_prompt, fetch_documentation, prompt, proposal};
use wormation_nodes::{BuiltinOptions, Registry};

#[test]
fn preview_validates_atomic_edit_without_changing_original() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let base = default_definition();
    let edits: Vec<Patch> = serde_json::from_value(json!([
        {"op":"add_node","type":"core.set","id":"prepare","after":"start"},
        {"op":"set_config","node":"prepare","path":["assignments"],"value":[{"name":"id","value":"{{ $json.id }}"}]},
        {"op":"rename","name":"Prepare request"}
    ])).unwrap();
    let (name, preview) = proposal(&registry, "Original", &base, edits).unwrap();
    assert_eq!(name, "Prepare request");
    assert_eq!(preview.edges[0].to, "prepare");
    assert!(preview.node("prepare").is_some());
    assert!(base.node("prepare").is_none());
    let edits: Vec<Patch> = serde_json::from_value(json!([
        {"op":"rename","name":"Must not be applied"},
        {"op":"connect","from":"prepare","to":"start"}
    ]))
    .unwrap();
    assert!(proposal(&registry, &name, &preview, edits).is_err());
}

#[test]
fn link_pairs_are_proposed_only_as_a_whole() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let base = default_definition();
    let out = json!({"op":"add_node","type":"core.linkOut","id":"toLog","after":"start"});
    let into = json!({"op":"add_node","type":"core.linkIn","id":"fromStart","after":"toLog"});
    let pair = serde_json::from_value(json!([out, into])).unwrap();
    let (_, preview) = proposal(&registry, "Links", &base, pair).unwrap();
    assert!(
        preview
            .edges
            .iter()
            .any(|edge| edge.from == "toLog" && edge.to == "fromStart")
    );
    let half = serde_json::from_value(json!([out])).unwrap();
    let error = proposal(&registry, "Links", &base, half)
        .unwrap_err()
        .to_string();
    assert!(error.contains("Link Out `toLog` needs"), "{error}");
}

#[test]
fn pin_owners_follow_validated_edits_in_order() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let add = json!({"op":"add_node","type":"core.noop","id":"step","after":"start"});
    let (_, mut base) = proposal(
        &registry,
        "Original",
        &default_definition(),
        serde_json::from_value(json!([add])).unwrap(),
    )
    .unwrap();
    for node in &mut base.nodes {
        node.pin_data.insert("main".into(), vec![]);
    }
    let review = |edits| {
        wormation_assistant::reviewed_proposal(
            &registry,
            "Original",
            &base,
            serde_json::from_value(edits).unwrap(),
            wormation_expr::Tz::UTC,
        )
        .unwrap()
    };
    let renamed = review(json!([
        {"op":"set_node_id","node":"step","id":"other"},
        {"op":"set_node_id","node":"other","id":"finalStep"},
        add
    ]));
    assert_eq!(renamed.pin_owners["start"], "start");
    assert_eq!(renamed.pin_owners["finalStep"], "step");
    assert_eq!(renamed.pin_owners.len(), 2);
    assert!(renamed.graph.node("step").unwrap().pin_data.is_empty());
    let replaced = review(json!([{"op":"remove_node","node":"step"}, add]));
    assert_eq!(replaced.pin_owners.len(), 1);
    assert!(replaced.graph.node("step").unwrap().pin_data.is_empty());
}

#[test]
fn configuring_away_an_empty_pinned_port_is_rejected() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let add = serde_json::from_value(json!([{
        "op":"add_node", "type":"core.switch", "id":"route", "after":"start",
        "config":{"rules":[{}], "fallback":true}
    }]))
    .unwrap();
    let (_, mut base) = proposal(&registry, "Routes", &default_definition(), add).unwrap();
    let route = base.nodes.iter_mut().find(|n| n.id == "route").unwrap();
    for port in ["0", "fallback"] {
        route.pin_data.insert(port.into(), vec![]);
    }
    proposal(&registry, "Routes", &base, vec![]).unwrap();
    let edit = serde_json::from_value(json!([{
        "op":"set_config", "node":"route", "path":["fallback"], "value":false
    }]))
    .unwrap();
    let error = proposal(&registry, "Routes", &base, edit).unwrap_err();
    assert!(error.to_string().contains("invalid pinned data"), "{error}");
}

#[test]
fn oversized_context_keeps_used_and_requested_fields_and_never_truncates_the_draft() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let mut request = Request {
        purpose: Purpose::Configure,
        prompt: "Add core.filter".into(),
        name: "Large".into(),
        draft: default_definition(),
        run: None,
        documentation: None,
        history: vec![],
    };
    // Built-in descriptors vary with enabled features. Exceed the actual budget by 1 KiB.
    let remaining = 96 * 1024 - prompt(&registry, &request).unwrap().len();
    request.draft.nodes[0].config = json!({"text":"x".repeat(remaining + 1024)});
    let compact = prompt(&registry, &request).unwrap();
    assert!(compact.len() <= 96 * 1024);
    let context: serde_json::Value = serde_json::from_str(&compact).unwrap();
    assert_eq!(context["catalogue_abbreviated"], true);
    assert_eq!(
        context["draft"]["nodes"][0]["config"],
        request.draft.nodes[0].config
    );
    let nodes = context["nodes"].as_array().unwrap();
    for kind in ["core.filter", "trigger.start"] {
        assert!(
            nodes
                .iter()
                .any(|n| n["type"] == kind && n.get("fields").is_some())
        );
    }
    assert!(
        nodes
            .iter()
            .any(|n| n["type"] == "core.noop" && n.get("fields").is_none())
    );
    request.draft.nodes[0].config = json!({"text":"x".repeat(100 * 1024)});
    let error = prompt(&registry, &request).unwrap_err().to_string();
    assert!(error.contains("96 KiB") && error.contains("node configurations"));
}

#[test]
fn editor_context_contains_draft_and_catalogue_within_the_limit() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let mut request = Request {
        purpose: Purpose::Edit,
        prompt: "Keep orders with valid IDs".into(),
        name: "Orders".into(),
        draft: default_definition(),
        run: None,
        documentation: None,
        history: vec![],
    };
    request.draft.nodes[0]
        .pin_data
        .insert("main".into(), vec![json!({"sample": "private-pin"})]);
    request.draft.nodes.push(serde_json::from_value(json!({
        "id":"review", "type":"core.log", "behaviorVersion":3,
        "config":{"level":"warning","message":"private-message {{ $json.id }}",
            "conditions":{"conditions":[{"left":"{{ $json.id }}","operator":"equals","right":"private-comparison"}]}}
    })).unwrap());
    let context = prompt(&registry, &request).unwrap();
    request.draft.nodes[0].pin_data.clear();
    assert_eq!(prompt(&registry, &request).unwrap(), context);
    request.draft.nodes[0].pin_data.insert(
        "main".into(),
        vec![json!({"sample":"private-pin".repeat(90_000)})],
    );
    assert_eq!(prompt(&registry, &request).unwrap(), context);
    let berlin =
        wormation_assistant::prompt_in_zone(&registry, &request, "Europe/Berlin".parse().unwrap())
            .unwrap();
    assert!(berlin.contains(r#""flow_timezone":"Europe/Berlin""#));
    assert!(berlin.contains("Omit the time zone to use the flow default"));
    assert!(!context.contains("private-pin"));
    assert!(!context.contains("private-message") && !context.contains("private-comparison"));
    for purpose in [Purpose::Edit, Purpose::Expression, Purpose::Configure] {
        request.purpose = purpose;
        let input = prompt(&registry, &request).unwrap();
        assert!(input.len() <= 96 * 1024 && !input.contains("private-pin"));
        for token in [
            "%Y-%m-%d",
            "%.6f",
            "%:z",
            "Internal Table mappings and filters, prefer {{ $now }} alone",
            "Date, Time, Date and time, and Date and time with time zone",
            "Never append Z to a local value",
            "{{ $now.toIso() }} for UTC",
            "$json.created_at.toDateString()",
            "$now.toTimeString()",
            "$now.toDateTimeString(",
            "strftime",
            "parseDate",
        ] {
            assert!(input.contains(token));
        }
    }
    request.purpose = Purpose::Explain;
    assert!(
        !prompt(&registry, &request)
            .unwrap()
            .contains("date_formats")
    );
    let message: serde_json::Value = serde_json::from_str(&context).unwrap();
    assert!(message["run"].is_null());
    assert_eq!(message["draft"]["nodes"][0]["id"], "start");
    assert!(
        message["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["type"] == "core.filter")
    );
    request.prompt = "x".repeat(8193);
    assert!(prompt(&registry, &request).is_err());
}

#[test]
fn date_proposals_validate_changed_fields_only() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let add = |config| {
        serde_json::from_value(json!([{
            "op":"add_node","type":"core.dateTime","id":"date","after":"start","config":config
        }]))
        .unwrap()
    };
    let in_berlin = |config| {
        wormation_assistant::proposal_in_zone(
            &registry,
            "Date",
            &default_definition(),
            add(config),
            "Europe/Berlin".parse().unwrap(),
        )
    };
    assert!(in_berlin(json!({"format":"%FT%TZ"})).is_err());
    assert!(in_berlin(json!({"format":"%FT%TZ","timezone":"UTC"})).is_ok());
    assert!(in_berlin(json!({"source":"{{ formatDate($now, '%FT%TZ') }}"})).is_err());
    for config in [
        json!({"format":"YYYY-MM-DD"}),
        json!({"inputFormat":"%Q"}),
        json!({"format":"%#z"}),
        json!({"format":"%FT%TZ", "timezone":"Europe/Berlin"}),
        json!({"inputFormat":"%H:%M:%S"}),
        json!({"source":"{{ $json.date.toFormat('yyyy-MM-dd') }}"}),
        json!({"source":"{{ formatDate($json.date, '%Y' }}"}),
        json!({"source":"{{ $json.date.toDateTimeString('Bad/Zone') }}"}),
    ] {
        assert!(matches!(
            proposal(&registry, "Date", &default_definition(), add(config)),
            Err(wormation_assistant::Error::Date(_))
        ));
    }
    let (_, mut existing) = proposal(
        &registry,
        "Date",
        &default_definition(),
        add(json!({
            "inputFormat":"%F %T %#z","format":"report-%Y-%m","source":"{{ $json.date }}"
        })),
    )
    .unwrap();
    let set_zone = || {
        serde_json::from_value(json!([{
            "op":"set_config", "node":"date", "path":["timezone"], "value":"Europe/Berlin"
        }]))
        .unwrap()
    };
    existing.nodes.last_mut().unwrap().config["format"] = json!("%FT%TZ");
    assert!(matches!(
        proposal(&registry, "Date", &existing, set_zone()),
        Err(wormation_assistant::Error::Date(message)) if message.contains("literal Z")
    ));
    existing.nodes.last_mut().unwrap().config["mode"] = json!("shift");
    let (_, shifted) = proposal(&registry, "Date", &existing, set_zone()).unwrap();
    let enable_format = serde_json::from_value(json!([{
        "op":"set_config", "node":"date", "path":["mode"], "value":"format"
    }]))
    .unwrap();
    assert!(matches!(
        proposal(&registry, "Date", &shifted, enable_format),
        Err(wormation_assistant::Error::Date(message)) if message.contains("literal Z")
    ));
    existing.nodes.last_mut().unwrap().config["mode"] = json!("format");
    existing.nodes.last_mut().unwrap().config["format"] = json!("%FT%T%:z");
    assert!(proposal(&registry, "Date", &existing, set_zone()).is_ok());
    existing.nodes.last_mut().unwrap().config["format"] = json!("YYYY-MM-DD");
    assert!(proposal(&registry, "Date", &existing, set_zone()).is_ok());
    let edits =
        serde_json::from_value(json!([{"op":"rename","name":"Keep existing formatting"}])).unwrap();
    assert!(proposal(&registry, "Date", &existing, edits).is_ok());
    // A new ID does not turn an old format into an edit.
    let edits = serde_json::from_value(json!([
        {"op":"set_node_id","node":"date","id":"reportDate"},
        {"op":"set_node_name","node":"reportDate","name":"Report date"}
    ]))
    .unwrap();
    let (_, renamed) = proposal(&registry, "Date", &existing, edits).unwrap();
    assert_eq!(renamed.node("reportDate").unwrap().name, "Report date");
    assert_eq!(renamed.edges.last().unwrap().to, "reportDate");
}

#[test]
fn proposed_dates_distinguish_expressions_from_literal_mapping_data() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let propose = |kind, config| {
        let edits = serde_json::from_value(json!([{
            "op":"add_node","type":kind,"id":"next","after":"start","config":config
        }]))
        .unwrap();
        proposal(&registry, "Mapping", &default_definition(), edits)
    };
    let source = "{{ formatDate($now, '%Q') }}";
    for (kind, config) in [
        (
            "core.set",
            json!({"assignments":[{"name":"date","value":source}]}),
        ),
        (
            "core.mapFields",
            json!({"version":1,"rules":[{"to":["date"],"expr":source}]}),
        ),
        (
            "core.dateTime",
            json!({"$expressions":{"outputField":source}}),
        ),
    ] {
        assert!(matches!(
            propose(kind, config),
            Err(wormation_assistant::Error::Date(_))
        ));
    }
    let literal = json!({"version":1,"rules":[{"to":["example"],"literal":source}]});
    assert!(propose("core.mapFields", literal).is_ok());
}

#[tokio::test]
async fn documentation_fetch_rejects_nonpublic_addresses_before_connecting() {
    for location in [
        "http://127.0.0.1/docs",
        "http://[::1]:8080/docs",
        "file:///etc/hosts",
    ] {
        assert!(fetch_documentation(location).await.is_err());
    }
}

#[test]
fn code_context_shares_only_the_selected_script() {
    let mut draft = default_definition();
    draft.nodes[0]
        .pin_data
        .insert("main".into(), vec![json!({"sample": "private-pin"})]);
    for node in [
        json!({"id":"other", "type":"core.code", "config":{"source":"private-script"}}),
        json!({"id":"script", "type":"core.code", "config":{"mode":"each", "source":"return $json;"}}),
        json!({"id":"dynamic", "type":"core.code", "config":{"$expressions":{"mode":"{{ $json.mode }}"}}}),
        json!({"id":"long", "type":"core.code", "config":{"source":"x".repeat(64 * 1024 + 1)}}),
    ] {
        draft.nodes.push(serde_json::from_value(node).unwrap());
    }
    let ask = |node: &str, goal: &str| code_prompt(&draft, node, goal, vec![]);
    let text = ask("script", "Add a position").unwrap();
    assert!(!text.contains("private-pin") && !text.contains("private-script"));
    let context: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(context["purpose"], "code");
    assert_eq!(context["script"]["mode"], "each");
    assert_eq!(context["script"]["source"], "return $json;");
    let context: serde_json::Value =
        serde_json::from_str(&ask("dynamic", "Explain").unwrap()).unwrap();
    assert_eq!(context["script"]["mode"], "expression");
    for (node, goal) in [
        ("start", "Explain"),
        ("missing", "Explain"),
        ("long", "Explain"),
        ("script", " "),
        ("script", &"x".repeat(8193)),
    ] {
        assert!(ask(node, goal).is_err(), "{node}");
    }
}
