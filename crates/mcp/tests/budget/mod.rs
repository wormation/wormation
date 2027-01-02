//! Every result stays within what all supported agents pass to their model
//! (plan 411), and following the continuation returns everything once.
use std::sync::Arc;

use rmcp::{RoleClient, service::RunningService};
use wormation_nodes::{Node, NodeContext, NodeDescriptor, NodeError, NodeResult};

use super::*;

const MAX_BYTES: usize = 8 * 1024;
const MAX_CHARS: usize = 14_000;

type Client = RunningService<RoleClient, ()>;

/// Stands in for a plugin whose form is as large as the host accepts.
struct LargeForm;

#[async_trait::async_trait]
impl Node for LargeForm {
    fn runtime_kind(&self) -> &'static str {
        "wasm"
    }

    fn descriptor(&self) -> NodeDescriptor {
        let mut fields = vec![
            json!({"name":"resource","label":"Resource","type":"select","default":"issue",
            "options":[{"value":"issue","label":"Issue"},{"value":"file","label":"File"}]}),
        ];
        fields.extend((0..260).map(|n| {
            json!({"name":format!("field{n}"),"label":format!("Größe {n} 👩‍💻"),"type":"string",
                "required":n >= 258,"help":"Long help text for this field"})
        }));
        fields.push(
            json!({"name":"path","label":"Path","type":"string","required":true,
            "showIf":{"resource":["file"]}}),
        );
        NodeDescriptor {
            kind: "com.example.large".into(),
            display_name: "Large form".into(),
            category: "Plugins".into(),
            description: "Fixture".into(),
            icon: "box".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({ "fields": fields }),
            credentials: &[],
        }
    }

    async fn execute(&self, _: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        unreachable!("fixture is never executed")
    }
}

fn within(value: &Value) {
    let compact = value.to_string().len();
    let pretty = serde_json::to_string_pretty(value).unwrap();
    assert!(compact <= MAX_BYTES, "{compact} bytes");
    assert!(pretty.chars().count() <= MAX_CHARS, "{}", pretty.len());
}

fn check(name: &str, result: &CallToolResult) {
    let text = &result.content[0].as_text().unwrap().text;
    if result.is_error == Some(true) {
        assert!(!text.trim().is_empty(), "{name}");
        within(&json!(text));
        return;
    }
    let value = result.structured_content.as_ref().unwrap();
    within(value);
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        *value,
        "{name}"
    );
}

/// Every part of a result, following only `next_cursor`.
pub(super) async fn parts(client: &Client, name: &'static str, arguments: Value) -> Vec<Value> {
    let mut parts = Vec::new();
    let mut arguments = arguments;
    loop {
        let result = client
            .call_tool(tool(name, arguments.clone()))
            .await
            .unwrap();
        check(name, &result);
        assert_ne!(result.is_error, Some(true), "{name}: {result:?}");
        let part = result.structured_content.unwrap();
        let next = part["next_cursor"].clone();
        if !next.is_null() {
            assert_eq!(part["complete"], false, "{name}: {part}");
            assert!(part["next_step"].as_str().unwrap().contains(name));
        }
        parts.push(part);
        if next.is_null() {
            return parts;
        }
        arguments["cursor"] = next;
        assert!(parts.len() < 200, "{name} does not end");
    }
}

/// Join a top-level list whose entries each fit in one part.
pub(super) fn joined(parts: &[Value], pointer: &str) -> Vec<Value> {
    parts
        .iter()
        .filter_map(|part| part.pointer(pointer)?.as_array())
        .flatten()
        .cloned()
        .collect()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn every_result_fits_and_continues(pool: PgPool) {
    let owner = user(&pool, "default").await;
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.register(Arc::new(LargeForm));
    let router = wormation_mcp::router(
        pool.clone(),
        registry,
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (token, _) = api_tokens::issue(&pool, &owner, "all", false, Scope::ALL.into(), None)
        .await
        .unwrap();
    let client = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url).auth_header(token),
        ))
        .await
        .unwrap();

    // Missing and wrong arguments, for every tool: a readable tool error.
    let tools = client.list_tools(None).await.unwrap().tools;
    assert!(tools.len() > 130);
    for entry in &tools {
        let name: &'static str = entry.name.to_string().leak();
        for arguments in [
            json!({}),
            json!({"id":"x".repeat(20_000),"cursor":"part.0"}),
        ] {
            let result = client.call_tool(tool(name, arguments)).await;
            check(
                name,
                &result.unwrap_or_else(|error| panic!("{name}: {error}")),
            );
        }
        let paged = entry
            .annotations
            .as_ref()
            .is_some_and(|hints| hints.read_only_hint == Some(true));
        assert!(
            !paged || entry.input_schema["properties"].get("cursor").is_some(),
            "{name} has no continuation"
        );
    }
    let unknown = client.call_tool(tool("no_such_tool", json!({}))).await;
    assert!(unknown.unwrap_err().to_string().contains("tool not found"));

    // A form near the 32 KiB limit, with multibyte labels.
    let form = parts(
        &client,
        "describe_node_type",
        json!({"type":"com.example.large"}),
    )
    .await;
    assert!(form.len() > 3);
    let mut fields = joined(&form, "/configSchema/fields");
    for field in &mut fields {
        field.as_object_mut().unwrap().remove("runtimeType");
    }
    assert_eq!(
        json!(fields),
        LargeForm.descriptor().config_schema["fields"]
    );

    // The catalogue uses offsets and names the next call.
    let mut kinds = Vec::new();
    let mut offset = json!(0);
    while !offset.is_null() {
        let page = &parts(&client, "list_node_types", json!({"offset":offset})).await[0];
        if !page["next_offset"].is_null() {
            assert!(page["next_step"].as_str().unwrap().contains("offset"));
        }
        kinds.extend(
            joined(std::slice::from_ref(page), "/node_types")
                .iter()
                .map(|n| format!("{}@{}", n["type"], n["behavior_version"])),
        );
        offset = page["next_offset"].clone();
        if offset.is_null() {
            assert_eq!(page["total"], kinds.len());
        }
    }
    let unique: std::collections::HashSet<_> = kinds.iter().collect();
    assert_eq!(unique.len(), kinds.len());

    // Large drafts save, warn, validate and read back completely.
    let mut operations = vec![
        json!({"op":"add_node","type":"com.example.large","id":"large",
        "config":{"field1":"value","typo":true}}),
    ];
    operations.extend((0..90).map(|n| {
        json!({"op":"add_node","type":"core.set","id":format!("set{n}"),
            "config":{"assignments":[{"name":"text","value":"ü".repeat(200)}],"keepOnlySet":true}})
    }));
    let created = client
        .call_tool(tool(
            "create_flow",
            json!({"name":"Large","operations":operations}),
        ))
        .await
        .unwrap();
    check("create_flow", &created);
    let created = created.structured_content.unwrap();
    let warnings = created["warnings"].to_string();
    for expected in [
        "node `large`: required field `field258` (Größe 258 👩‍💻) has no value",
        "required field `field259`",
        "node `large`: unknown field `typo`",
    ] {
        assert!(warnings.contains(expected), "{warnings}");
    }
    assert!(!warnings.contains("`path`") && !warnings.contains("`field1`"));
    let mut nodes = Vec::new();
    let mut offset = json!(0);
    while !offset.is_null() {
        let page = parts(
            &client,
            "get_flow",
            json!({"id":created["id"],"node_offset":offset,"limit":50}),
        )
        .await;
        nodes.extend(joined(&page, "/nodes"));
        offset = page.last().unwrap()["next_node_offset"].clone();
    }
    assert_eq!(nodes.len(), 92);
    let ids: std::collections::HashSet<_> = nodes.iter().map(|n| n["id"].to_string()).collect();
    assert_eq!(ids.len(), 92);
    let checked = parts(
        &client,
        "validate_flow",
        json!({"definition":{"nodes":nodes,"edges":[]}}),
    )
    .await;
    let checked = joined(&checked, "/warnings");
    assert!(checked.iter().any(|w| w.to_string().contains("field259")));
    assert!(checked.iter().any(|w| w.to_string().contains("`typo`")));
    let fixed = client
        .call_tool(tool(
            "patch_flow",
            json!({"id":created["id"],"expected_draft_version":created["draft_version"],"operations":[
                {"op":"set_config","node":"large","path":["field258"],"value":"set"},
                {"op":"set_config","node":"large","path":["resource"],"value":"file"},
            ]}),
        ))
        .await
        .unwrap();
    check("patch_flow", &fixed);
    let warnings = fixed.structured_content.unwrap()["warnings"].to_string();
    assert!(!warnings.contains("field258") && warnings.contains("`path` (Path)"));

    // One stored row larger than any single result.
    let table = client
        .call_tool(tool(
            "edit_internal_table",
            json!({"change":{"operation":"create_table","name":"Rows"}}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let table = &table["schema"]["id"];
    let schema = client
        .call_tool(tool(
            "edit_internal_table",
            json!({"table_id":table,"revision":1,"change":{"operation":"add_column",
                "column":{"name":"Body","kind":"text"}}}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let column = schema["schema"]["columns"][0]["id"].as_str().unwrap();
    let body = "Zeile \"ü\"\n".repeat(4000);
    for text in [&body, "short"] {
        let saved = client
            .call_tool(tool(
                "edit_internal_row",
                json!({"table_id":table,"change":{"operation":"create","cells":{"values":{(column):text}}}}),
            ))
            .await
            .unwrap();
        check("edit_internal_row", &saved);
        assert_ne!(saved.is_error, Some(true), "{saved:?}");
    }
    let export = parts(
        &client,
        "export_internal_table_rows",
        json!({
            "table_id":table, "revision":2, "scope":"entire_table"
        }),
    )
    .await;
    let csv: String = export
        .iter()
        .filter_map(|part| part["csv"].as_str())
        .collect();
    assert_eq!(
        csv,
        format!(
            "{}\r\n\"{}\"\r\nshort\r\n",
            schema["schema"]["columns"][0]["key"].as_str().unwrap(),
            body.replace('"', "\"\"")
        )
    );
    assert_eq!(
        export
            .iter()
            .filter_map(|part| part["count"].as_u64())
            .sum::<u64>(),
        2
    );
    let rows = parts(&client, "list_internal_rows", json!({"table_id":table})).await;
    let text: String = rows
        .iter()
        .flat_map(|part| part["rows"].as_array().cloned().unwrap_or_default())
        .filter_map(|row| {
            Some(
                row.pointer(&format!("/values/{column}"))?
                    .as_str()?
                    .to_owned(),
            )
        })
        .collect();
    assert_eq!(text, format!("{body}short"));

    // Resources continue through their URI.
    let list = client.list_resources(None).await.unwrap().resources;
    let mut uris: Vec<_> = list.into_iter().map(|resource| resource.uri).collect();
    uris.push("wormation://node-types/com.example.large".into());
    uris.push(format!(
        "wormation://flows/{}",
        created["id"].as_str().unwrap()
    ));
    for start in uris {
        let mut uri = Some(start.clone());
        let mut count = 0;
        while let Some(next) = uri {
            let read = client
                .read_resource(ReadResourceRequestParams::new(next.clone()))
                .await
                .unwrap_or_else(|error| panic!("{next}: {error}"));
            let ResourceContents::TextResourceContents { text, .. } = &read.contents[0] else {
                panic!()
            };
            uri = match serde_json::from_str::<Value>(text) {
                Ok(value) => {
                    within(&value);
                    value["next_uri"].as_str().map(str::to_owned)
                }
                Err(_) => {
                    within(&json!(text));
                    text.split_once("[Incomplete. Continue with ")
                        .map(|(_, next)| next.trim_end_matches(']').to_owned())
                }
            };
            count += 1;
            assert!(count < 100, "{start} does not end");
        }
    }
    client.cancel().await.unwrap();
    server.abort();
}
