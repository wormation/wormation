use super::*;

fn tool(name: &'static str, read_only: bool) -> Tool {
    let mut tool = Tool::new(
        name,
        "",
        json!({"type":"object","properties":{"id":{},"offset":{}}})
            .as_object()
            .unwrap()
            .clone(),
    );
    tool.annotations = Some(rmcp::model::ToolAnnotations::new().read_only(read_only));
    tool
}

fn within(value: &Value) {
    let compact = value.to_string();
    let pretty = serde_json::to_string_pretty(value).unwrap();
    assert!(compact.len() <= MAX_BYTES, "{} bytes", compact.len());
    assert!(pretty.chars().count() <= MAX_CHARS, "{}", pretty.len());
}

/// Merge a part into the data collected so far, using only what an agent sees.
fn merge(into: &mut Value, part: Value, at: &str, text: bool) {
    match (into, part) {
        (Value::Object(all), Value::Object(part)) => {
            for (key, value) in part {
                let here = at.strip_prefix(key.as_str()).unwrap_or_default();
                match all.get_mut(&key) {
                    Some(old) => merge(old, value, here.trim_start_matches('.'), text),
                    None => {
                        all.insert(key, value);
                    }
                }
            }
        }
        (Value::Array(all), Value::Array(part)) => {
            let (index, inner) = at
                .strip_prefix('[')
                .and_then(|rest| rest.split_once(']'))
                .map(|(index, inner)| (index.parse().unwrap(), inner))
                .unwrap_or((all.len(), ""));
            let mut part = part.into_iter();
            if index < all.len()
                && let Some(first) = part.next()
            {
                merge(&mut all[index], first, inner.trim_start_matches('.'), text);
            }
            all.extend(part);
        }
        (Value::String(all), Value::String(part)) => {
            assert!(text, "unannounced text continuation");
            all.push_str(&part);
        }
        (old, new) => panic!("cannot merge {old} and {new}"),
    }
}

fn read_all(value: &Value, arguments: Value) -> (Value, usize) {
    let tool = tool("get_example", true);
    let mut cursor: Option<String> = None;
    let mut all = json!({});
    for count in 1..500 {
        let mut call = arguments.as_object().unwrap().clone();
        if let Some(cursor) = cursor {
            call.insert("cursor".into(), cursor.into());
        }
        let mut call = Some(call);
        let request = Request::begin(&tool, &mut call).unwrap();
        assert!(!call.unwrap().contains_key("cursor"));
        let result = request.finish(CallToolResult::structured(value.clone()));
        let mut part = result.structured_content.unwrap();
        within(&part);
        let text = &result.content[0].as_text().unwrap().text;
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), part);
        let fields = part.as_object_mut().unwrap();
        let next = fields.remove("next_cursor");
        let complete = fields.remove("complete");
        fields.remove("next_step");
        let at = fields.remove("continues_at");
        let at = at.as_ref().and_then(Value::as_str).unwrap_or_default();
        let (at, text) = match at.split_once(" (") {
            Some((at, _)) => (at, true),
            None => (at, false),
        };
        merge(&mut all, part, at, text);
        let Some(next) = next else {
            return (all, count);
        };
        assert_eq!(complete, Some(json!(false)));
        cursor = Some(next.as_str().unwrap().to_owned());
    }
    panic!("continuation does not end");
}

#[test]
fn parts_return_all_data_once() {
    let fields: Vec<_> = (0..300)
        .map(|n| json!({"name":format!("field{n}"),"label":"Größe 👩‍💻","options":[{"value":n,"label":"\"q\""}]}))
        .collect();
    for (name, value) in [
        ("list", json!({"id":"a","fields":fields,"total":300})),
        (
            "text",
            json!({"chunk":"\"é\u{1}👩‍💻\n".repeat(9000),"z":true}),
        ),
        (
            "large entries",
            json!({"rows":[{"id":1,"v":"a".repeat(65536)},{"id":2,"v":"b".repeat(65536)}],"empty":{},"none":[]}),
        ),
        (
            "numbers",
            json!({"values":(0..9000).collect::<Vec<_>>(),"nested":{"k":vec![vec![1.5; 40]; 400]}}),
        ),
        (
            "keys",
            json!({"map":(0..900).map(|n| (format!("schlüssel-{n}"), json!(n))).collect::<Map<_,_>>()}),
        ),
    ] {
        let (all, count) = read_all(&value, json!({"id":"7"}));
        assert_eq!(all, value, "{name}");
        assert!(count > 1, "{name}");
    }
}

#[test]
fn deeply_nested_data_continues_as_json_text() {
    let deep = (0..40).fold(json!("x".repeat(9000)), |inner, _| json!({"a":[inner]}));
    let (all, count) = read_all(&deep, json!({}));
    assert!(count > 1);
    let pointer = "/a/0".repeat(MAX_DEPTH / 2);
    let text = all.pointer(&pointer).unwrap().as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        *deep.pointer(&pointer).unwrap()
    );
}

#[test]
fn list_entries_stay_whole_when_they_fit() {
    let rows: Vec<_> = (0..40)
        .map(|id| json!({"id":id,"text":"x".repeat(1500)}))
        .collect();
    let mut arguments = None;
    let request = Request::begin(&tool("get_example", true), &mut arguments).unwrap();
    let part = request
        .finish(CallToolResult::structured(json!({"rows":rows})))
        .structured_content
        .unwrap();
    for row in part["rows"].as_array().unwrap() {
        assert_eq!(row["text"].as_str().unwrap().len(), 1500);
    }
    assert!(part["next_cursor"].as_str().unwrap().ends_with("0-4"));
}

#[test]
fn both_limits_are_reachable() {
    // Flat text is bound by bytes, nested data by formatted characters.
    let flat = json!({"text":"x".repeat(MAX_BYTES - 40)});
    assert!(fits(&flat));
    let nested = json!({"a":{"b":{"c":{"d":vec![json!({"x":1}); 500]}}}});
    assert!(nested.to_string().len() < MAX_BYTES && !fits(&nested));
    let (all, _) = read_all(&nested, json!({}));
    assert_eq!(all, nested);
}

#[test]
fn native_paging_follows_the_last_part() {
    let rows = vec![json!({"text":"x".repeat(1500)}); 9];
    let page = json!({"rows":rows,"next_offset":9});
    let mut cursor = Value::Null;
    loop {
        let mut arguments = json!({"id":"a","cursor":cursor}).as_object().cloned();
        let request = Request::begin(&tool("get_example", true), &mut arguments).unwrap();
        let part = request
            .finish(CallToolResult::structured(page.clone()))
            .structured_content
            .unwrap();
        assert_eq!(part["complete"], false);
        if part["next_cursor"].is_null() {
            assert_eq!(part["next_offset"], 9);
            assert!(part["next_step"].as_str().unwrap().contains("offset from"));
            break;
        }
        assert!(part.get("next_offset").is_none());
        cursor = part["next_cursor"].clone();
    }
}

#[test]
fn cursors_are_bound_to_the_request_and_report_changes() {
    let tool = tool("get_example", true);
    let data = |first: &str| json!({"rows":[first,"y".repeat(7000),"z".repeat(7000)]});
    let first = Request::begin(&tool, &mut json!({"id":"a"}).as_object().cloned())
        .unwrap()
        .finish(CallToolResult::structured(data("same")))
        .structured_content
        .unwrap();
    let cursor = &first["next_cursor"];
    let other = Request::begin(
        &tool,
        &mut json!({"id":"b","cursor":cursor}).as_object().cloned(),
    );
    assert!(other.err().unwrap().contains("other arguments"));
    let broken = Request::begin(&tool, &mut json!({"cursor":"part.zz"}).as_object().cloned());
    assert!(broken.err().unwrap().contains("Invalid cursor"));
    // An explicit null equals an omitted argument.
    let mut repeated = json!({"id":"a","offset":null,"cursor":cursor})
        .as_object()
        .cloned();
    let part = Request::begin(&tool, &mut repeated)
        .unwrap()
        .finish(CallToolResult::structured(data("changed")))
        .structured_content
        .unwrap();
    assert_eq!(part["changed"], true);
    let gone = Request::begin(
        &tool,
        &mut json!({"id":"a","cursor":cursor}).as_object().cloned(),
    )
    .unwrap()
    .finish(CallToolResult::structured(json!({"rows":[]})));
    assert_eq!(gone.is_error, Some(true));
}

#[test]
fn a_tool_cursor_survives_a_split_page() {
    let mut paged = tool("list_example", true);
    paged.input_schema = std::sync::Arc::new(
        json!({"type":"object","properties":{"cursor":{}}})
            .as_object()
            .unwrap()
            .clone(),
    );
    let page = json!({"rows":vec!["x".repeat(3000); 4],"next_cursor":"native-2"});
    let mut cursor = json!("native-1");
    loop {
        let mut arguments = json!({"cursor":cursor}).as_object().cloned();
        let request = Request::begin(&paged, &mut arguments).unwrap();
        assert_eq!(arguments.unwrap()["cursor"], "native-1");
        let part = request
            .finish(CallToolResult::structured(page.clone()))
            .structured_content
            .unwrap();
        within(&part);
        cursor = part["next_cursor"].clone();
        assert_eq!(part["complete"], false);
        if cursor == "native-2" {
            break;
        }
    }
}

#[test]
fn writes_are_shortened_but_never_offer_a_repeat() {
    let request = Request::begin(&tool("patch_flow", false), &mut None).unwrap();
    let part = request
        .finish(CallToolResult::structured(
            json!({"id":"a","warnings":vec!["w".repeat(100); 400]}),
        ))
        .structured_content
        .unwrap();
    within(&part);
    assert_eq!(part["id"], "a");
    assert!(part.get("next_cursor").is_none());
    assert!(
        part["next_step"]
            .as_str()
            .unwrap()
            .contains("Do not repeat")
    );
}

#[test]
fn errors_are_visible_and_bounded() {
    let result = failure_from(ErrorData::invalid_params("é".repeat(20_000), None));
    assert_eq!(result.is_error, Some(true));
    within(&json!(result.content[0].as_text().unwrap().text));
}

#[test]
fn resources_continue_through_their_uri() {
    let text = "Zeile \"ü\"\n".repeat(3000);
    let mut uri = "wormation://docs/x".to_owned();
    let mut all = String::new();
    loop {
        let cursor = uri.split_once("cursor=").map(|(_, cursor)| cursor);
        let part = resource("wormation://docs/x", "text/plain", text.clone(), cursor).unwrap();
        within(&json!(part));
        match part.split_once("\n\n[Incomplete. Continue with ") {
            Some((part, next)) => {
                all.push_str(part);
                uri = next.trim_end_matches(']').to_owned();
            }
            None => {
                all.push_str(&part);
                break;
            }
        }
    }
    assert_eq!(all, text);
    assert!(resource("wormation://docs/x", "text/plain", text, Some("1-2")).is_err());
}
