use super::budget::{joined, parts};
use super::{
    BuiltinOptions, PgPool, Registry, RunEvents, Scope, ServiceExt, StreamableHttpClientTransport,
    StreamableHttpClientTransportConfig, ToolError, api_tokens, json, tool, user,
};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn scoped_internal_table_tools_use_the_same_catalog_as_the_service(pool: PgPool) {
    sqlx::query("INSERT INTO tenants (slug, name) VALUES ('table-other', 'Other')")
        .execute(&pool)
        .await
        .unwrap();
    let owner = user(&pool, "default").await;
    let other = user(&pool, "table-other").await;
    let issue = async |principal, name, scopes| {
        api_tokens::issue(&pool, principal, name, false, scopes, None)
            .await
            .unwrap()
            .0
    };
    let manager = issue(
        &owner,
        "Table manager",
        [Scope::TablesRead, Scope::TablesWrite, Scope::TablesManage].into(),
    )
    .await;
    let reader = issue(&owner, "Table reader", [Scope::TablesRead].into()).await;
    let writer = issue(
        &owner,
        "Row writer",
        [Scope::TablesRead, Scope::TablesWrite].into(),
    )
    .await;
    let outsider = issue(
        &other,
        "Foreign manager",
        [Scope::TablesRead, Scope::TablesManage].into(),
    )
    .await;
    let router = wormation_mcp::router(
        pool.clone(),
        Registry::with_builtins(&BuiltinOptions::default()),
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = |token| {
        StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url.as_str()).auth_header(token),
        )
    };
    let manager = ().serve(transport(manager)).await.unwrap();
    let reader = ().serve(transport(reader)).await.unwrap();
    let writer = ().serve(transport(writer)).await.unwrap();
    let outsider = ().serve(transport(outsider)).await.unwrap();
    let advertised = reader.list_tools(None).await.unwrap();
    assert!(!advertised.tools.iter().any(|t| t.name.contains("_kv_")));
    let kv_token = issue(&owner, "Key editor", [Scope::KvRead, Scope::KvWrite].into()).await;
    let keys = ().serve(transport(kv_token)).await.unwrap();
    let args = json!({"key":"orders.pageSize"});
    let set = || {
        tool(
            "set_kv_key",
            json!({"key":"orders.pageSize","value_json":"50"}),
        )
    };
    assert!(
        writer
            .call_tool(set())
            .await
            .tool_error()
            .to_string()
            .contains("kv:read")
    );
    let created = keys
        .call_tool(set())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let entry = keys
        .call_tool(tool("get_kv_key", args.clone()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(entry["value"], 50);
    let dash_token = issue(
        &owner,
        "Dashboard author",
        [Scope::DashboardsRead, Scope::DashboardsWrite, Scope::KvRead].into(),
    )
    .await;
    let dash = ().serve(transport(dash_token)).await.unwrap();
    let panel_id = "0e408cb2-529d-452b-ae72-79d9ee74fc43";
    let saved = dash
        .call_tool(tool(
            "save_dashboard",
            json!({
                "name":"Page size","definition":{"version":5,"panels":[{
                    "id":panel_id,"title":"Orders","chart":{"kind":"stat"},"query":{},
                    "source":{"kind":"kv_store","selections":[{"key":"orders.pageSize"}]}
                }]}
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let dashboard_id = &saved["dashboard"]["id"];
    let single = || {
        tool(
            "query_dashboard_panel",
            json!({
                "dashboard_id":dashboard_id,"expected_revision":1,"panel_id":panel_id
            }),
        )
    };
    let preview = tool(
        "preview_dashboard_panel",
        json!({
            "panel":saved["dashboard"]["definition"]["panels"][0]
        }),
    );
    for request in [single(), preview] {
        let response = dash
            .call_tool(request)
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(response["result"]["rows"][0][0], "50");
    }
    let results = dash
        .call_tool(tool(
            "query_dashboard_kv_panels",
            json!({
                "dashboard_id":dashboard_id,"expected_revision":1,"panel_ids":[panel_id]
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(results["outcomes"][0]["result"]["rows"][0][0], "50");
    let restricted = issue(&owner, "Dashboard only", [Scope::DashboardsRead].into()).await;
    let limited = ().serve(transport(restricted)).await.unwrap();
    assert!(
        limited
            .call_tool(single())
            .await
            .tool_error()
            .contains("kv:read")
    );
    assert!(
        !limited
            .list_tools(None)
            .await
            .unwrap()
            .tools
            .iter()
            .any(
                |t| t.name == "query_dashboard_kv_panels" || t.name == "export_internal_table_rows"
            )
    );
    let redacted = limited
        .call_tool(tool("get_dashboard", json!({"id":dashboard_id})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(redacted["kv_panels_redacted"], true);
    assert!(!redacted.to_string().contains("orders.pageSize"));
    assert_eq!(entry["metadata"]["revision"], created["revision"]);
    assert_eq!(
        wormation_app::kv::get(&pool, owner.tenant_id, "orders.pageSize")
            .await
            .unwrap()
            .value,
        50
    );
    let page = keys
        .call_tool(tool("list_kv_keys", json!({})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(page["entries"][0], entry["metadata"]);
    let mut delete = args;
    delete["revision"] = created["revision"].clone();
    keys.call_tool(tool("delete_kv_key", delete)).await.unwrap();
    for live in [true, false] {
        let response = keys
            .call_tool(tool(
                "set_kv_key",
                json!({"key":"oldClient","live":live,"value_json":"42"}),
            ))
            .await;
        assert!(response.is_err() || response.unwrap().is_error == Some(true));
    }
    assert!(
        wormation_db::kv::get(&pool, owner.tenant_id, "oldClient")
            .await
            .unwrap()
            .is_none()
    );
    for (kind, value) in [
        ("date", "2028-02-29"),
        ("datetime", "2028-02-29T22:15:30.123456"),
    ] {
        let key = format!("delivery.{kind}");
        keys.call_tool(tool(
            "set_kv_key",
            json!({"key":key,"value_type":kind,"value_json":json!(value).to_string()}),
        ))
        .await
        .unwrap();
        let entry = keys
            .call_tool(tool("get_kv_key", json!({"key":key})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(entry["metadata"]["kind"], kind);
        assert_eq!(entry["value"], value);
    }
    keys.cancel().await.unwrap();
    let row_list = advertised
        .tools
        .iter()
        .find(|tool| tool.name == "list_internal_rows")
        .unwrap();
    let input_schema = serde_json::to_string(&row_list.input_schema).unwrap();
    for property in [
        "combinator",
        "children",
        "starts_with",
        "ends_with",
        "contains_any",
        "contains_all",
        "contains_none",
        "not_equal",
        "not_contains",
        "not_starts_with",
        "not_ends_with",
    ] {
        assert!(input_schema.contains(property), "{input_schema}");
    }

    let save_folder = |name| tool("save_internal_table_folder", json!({"name": name}));
    for client in [&reader, &writer] {
        assert!(
            client
                .call_tool(save_folder("Denied"))
                .await
                .tool_error()
                .to_string()
                .contains("tables:manage")
        );
    }
    let folder = manager
        .call_tool(save_folder("Projects"))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let folder_id = folder["folder"]["id"].as_str().unwrap();
    let events = wormation_db::team::audit_page(&pool, owner.tenant_id, 0, 1)
        .await
        .unwrap();
    assert_eq!(events[0].action, "table.folder.create");
    assert_eq!(events[0].access_channel, "mcp");
    manager.call_tool(save_folder("Sales")).await.unwrap();
    let page = reader
        .call_tool(tool("list_internal_table_folders", json!({"limit": 1})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(page["folders"][0]["id"], folder_id);
    assert_eq!(page["folders"][0]["path"], json!(["Projects"]));
    let next = reader
        .call_tool(tool(
            "list_internal_table_folders",
            json!({"limit": 1, "offset": page["next_offset"]}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(next["folders"][0]["name"], "Sales");
    assert!(next["next_offset"].is_null());
    let delete = || {
        tool(
            "delete_internal_table_folder",
            json!({"folder_id": folder_id}),
        )
    };
    assert!(
        outsider
            .call_tool(delete())
            .await
            .tool_error()
            .to_string()
            .contains("folder is unavailable")
    );

    let request =
        json!({"change":{"operation":"create_table","name":"Requests","folder_id":folder_id}});
    assert!(
        reader
            .call_tool(tool("edit_internal_table", request.clone()))
            .await
            .tool_error()
            .to_string()
            .contains("tables:manage")
    );
    let response = manager
        .call_tool(tool("edit_internal_table", request))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let table = response["schema"]["id"].as_str().unwrap();
    assert_eq!(response["schema"]["folder_id"], folder_id);
    assert!(
        manager
            .call_tool(delete())
            .await
            .tool_error()
            .to_string()
            .contains("move the tables and subfolders out")
    );
    let unfile = || tool("move_internal_table", json!({"table_id": table}));
    let edit = |args| tool("edit_internal_table", args);
    let duplicate = manager
        .call_tool(edit(
            json!({"change":{"operation":"create_table","name":"Requests"}}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let second = &duplicate["schema"]["id"];
    let list = reader
        .call_tool(tool("list_internal_tables", json!({"search":"Requests"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(list["tables"].as_array().unwrap().len(), 2);
    assert!(
        manager
            .call_tool(unfile())
            .await
            .tool_error()
            .to_string()
            .contains("Unfiled")
    );
    let foreign = outsider
        .call_tool(save_folder("Foreign"))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let foreign_id = &foreign["folder"]["id"];
    for (request, message) in [
        (
            edit(
                json!({"change":{"operation":"create_table","name":" requests ","folder_id":folder_id}}),
            ),
            "this folder",
        ),
        (
            edit(
                json!({"change":{"operation":"create_table","name":"Other","folder_id":foreign_id}}),
            ),
            "folder is unavailable",
        ),
        (
            tool(
                "move_internal_table",
                json!({"table_id":table,"folder_id":foreign_id}),
            ),
            "folder is unavailable",
        ),
    ] {
        assert!(
            manager
                .call_tool(request)
                .await
                .tool_error()
                .to_string()
                .contains(message)
        );
    }
    let rename = |revision, name| {
        edit(json!({"table_id":second,"revision":revision,
        "change":{"operation":"rename_table","name":name}}))
    };
    manager.call_tool(rename(1, "Temporary")).await.unwrap();
    assert!(
        writer
            .call_tool(unfile())
            .await
            .tool_error()
            .to_string()
            .contains("tables:manage")
    );
    let moved = manager
        .call_tool(unfile())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(moved["table"]["folder_id"].is_null());
    assert_eq!(moved["table"]["revision"], 1);
    assert!(
        manager
            .call_tool(rename(2, "Requests"))
            .await
            .tool_error()
            .to_string()
            .contains("Unfiled")
    );
    manager
        .call_tool(edit(json!({"table_id":second,"revision":2,
        "change":{"operation":"delete_table"}})))
        .await
        .unwrap();
    manager.call_tool(delete()).await.unwrap();
    let schema = manager
        .call_tool(tool(
            "edit_internal_table",
            json!({
                "table_id": table, "revision": 1,
                "change":{"operation":"add_column","column":{"name":"Sequence","kind":"bigint"}},
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let column = schema["schema"]["columns"][0]["id"].as_str().unwrap();
    let row = json!({"table_id": table, "change":{"operation":"create","cells":{"values":{(column):"9223372036854775807"}}}});
    assert!(
        reader
            .call_tool(tool("edit_internal_row", row.clone()))
            .await
            .tool_error()
            .to_string()
            .contains("tables:write")
    );
    let created = manager
        .call_tool(tool("edit_internal_row", row))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let page = reader.call_tool(tool("list_internal_rows", json!({
        "table_id": table, "query":{"filters":[{"column":column,"operator":"equal","value":"9223372036854775807"}]},
    }))).await.unwrap().structured_content.unwrap();
    assert_eq!(page["rows"][0], created);
    let grouped = json!({
        "table_id": table,
        "query": {"filters": {"combinator":"and","children":[
            {"column":column,"operator":"not_empty"},
            {"combinator":"or","children":[
                {"column":column,"operator":"equal","value":"7"},
                {"column":column,"operator":"equal","value":"9223372036854775807"}
            ]}
        ]}}
    });
    let page = reader
        .call_tool(tool("list_internal_rows", grouped.clone()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(page["rows"], json!([created]));
    let lower = json!({"table_id": table, "change":{"operation":"create","cells":{"values":{(column):"7"}}}});
    let lower = manager
        .call_tool(tool("edit_internal_row", lower))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let sort = json!([{"column": column, "direction": "ascending"}]);
    let export = json!({"table_id":table, "revision":2, "scope":"current_view",
        "filters":grouped["query"]["filters"], "sort":sort});
    let download = || tool("export_internal_table_rows", export.clone());
    assert!(
        advertised
            .tools
            .iter()
            .any(|t| t.name == "export_internal_table_rows")
    );
    assert!(
        limited
            .call_tool(download())
            .await
            .tool_error()
            .contains("tables:read")
    );
    assert!(
        outsider
            .call_tool(download())
            .await
            .tool_error()
            .contains("unavailable")
    );
    let csv = reader
        .call_tool(download())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(csv["count"], 2);
    assert_eq!(
        csv["csv"],
        format!(
            "{}\r\n7\r\n9223372036854775807\r\n",
            schema["schema"]["columns"][0]["key"].as_str().unwrap()
        )
    );
    let mut sorted = json!({"table_id": table, "query": {"limit": 1, "sort": sort}});
    for (expected, more) in [(&lower, true), (&created, false)] {
        let page = reader
            .call_tool(tool("list_internal_rows", sorted.clone()))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(page["rows"], json!([expected]));
        assert_eq!(page["has_more"], more);
        sorted["query"]["cursor"] = page["next_cursor"].clone();
    }
    let view = json!({"table_id":table, "name":"Grouped", "filters":grouped["query"]["filters"], "sort": sort});
    assert!(
        reader
            .call_tool(tool("create_internal_table_view", view.clone()))
            .await
            .tool_error()
            .to_string()
            .contains("tables:write")
    );
    let saved = manager
        .call_tool(tool("create_internal_table_view", view))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let list = json!({"table_id":table});
    assert_eq!(
        reader
            .call_tool(tool("list_internal_table_views", list.clone()))
            .await
            .unwrap()
            .structured_content
            .unwrap()["views"],
        json!([saved["view"]])
    );
    assert!(
        outsider
            .call_tool(tool("list_internal_table_views", list))
            .await
            .tool_error()
            .to_string()
            .contains("unavailable")
    );
    let delete = json!({"table_id":table,"view_id":saved["view"]["id"]});
    assert!(
        reader
            .call_tool(tool("delete_internal_table_view", delete.clone()))
            .await
            .tool_error()
            .to_string()
            .contains("tables:write")
    );
    assert_eq!(
        manager
            .call_tool(tool("delete_internal_table_view", delete))
            .await
            .unwrap()
            .structured_content
            .unwrap(),
        json!({"deleted":true})
    );
    let unavailable = outsider
        .call_tool(tool("list_internal_rows", grouped))
        .await
        .tool_error();
    assert!(
        unavailable.to_string().contains("unavailable"),
        "{unavailable}"
    );
    let unavailable = outsider
        .call_tool(tool("get_internal_table", json!({"table_id":table})))
        .await
        .tool_error();
    assert!(
        unavailable.to_string().contains("unavailable"),
        "{unavailable}"
    );
    let uuid = table.parse().unwrap();
    let direct = wormation_app::internal_tables::get(
        &pool,
        owner.tenant_id,
        uuid,
        created["id"].as_str().unwrap().parse().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        json!(direct),
        created,
        "MCP and the shared service return the same row"
    );
    let update = json!({"table_id":table,"revision":2,
        "change":{"operation":"update_table","name":"Requests","icon":{"action":"set","id":"clipboard-check"}}});
    assert!(
        reader
            .call_tool(tool("edit_internal_table", update.clone()))
            .await
            .tool_error()
            .to_string()
            .contains("tables:manage")
    );
    let updated = manager
        .call_tool(tool("edit_internal_table", update))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(updated["schema"]["icon"], "clipboard-check");
    let rating = manager.call_tool(tool("edit_internal_table", json!({
        "table_id":table,"revision":3,"change":{"operation":"add_column","column":{
            "name":"Score","kind":"rating","settings":{"type":"rating","max":8,"glyph":"heart","color":"ffaa11"}
        }}
    }))).await.unwrap().structured_content.unwrap();
    assert_eq!(
        rating["schema"]["columns"][1]["settings"],
        json!({"type":"rating","max":8,"glyph":"heart","color":"#FFAA11"})
    );
    let list = reader
        .call_tool(tool("list_internal_tables", json!({})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(
        list["icon_choices"]
            .as_array()
            .unwrap()
            .contains(&json!("clipboard-check"))
    );
    assert_eq!(list["tables"][0]["icon"], "clipboard-check");
    let full = parts(&reader, "list_table_icon_choices", json!({})).await;
    let choices = joined(&full, "/icon_choices");
    let found = parts(
        &reader,
        "list_table_icon_choices",
        json!({"search":"warehouse"}),
    )
    .await;
    assert_eq!(
        found[0]["icon_choices"],
        json!(["warehouse", "warehouse-waves"])
    );
    assert!(choices.len() >= 2241);
    assert!(choices.contains(&json!("warehouse")));
    assert!(choices.contains(&json!("emoji:👩‍💻")));
    let mut csv = format!("Sequence,unused\n{}7,", "7,x\n".repeat(100));
    csv.push_str(&"x".repeat(10 * 1024 * 1024 - csv.len()));
    let import = json!({"table_id": table, "revision":rating["schema"]["revision"],
        "csv":csv, "mapping":[column, "ignore"]});
    for tool_name in [
        "preview_internal_table_import",
        "import_internal_table_rows",
    ] {
        assert!(
            reader
                .call_tool(tool(tool_name, import.clone()))
                .await
                .tool_error()
                .to_string()
                .contains("tables:write")
        );
        let response = writer
            .call_tool(tool(tool_name, import.clone()))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(response["count"], 101);
    }
    let mut revision = 4;
    let mut values = json!({});
    for (kind, value) in [
        ("url", "https://example.org/A%20B?p=2#here"),
        ("email", "Name+tag@Example.org"),
        ("phone", "+49 (12) 345"),
        ("external_id", "0001"),
        ("uuid", "01603e0b-9b6a-4b6a-a3ad-e01b551cecd8"),
        ("ip_address", "2001:db8::1"),
        ("decimal", "123456789012345.6789"),
        ("percentage", "-12.500000"),
        ("duration", "90061005"),
    ] {
        let schema=manager.call_tool(tool("edit_internal_table",json!({"table_id":table,"revision":revision,"change":{"operation":"add_column","column":{"name":kind,"kind":kind}}}))).await.unwrap().structured_content.unwrap();
        revision += 1;
        let id = schema["schema"]["columns"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["id"]
            .as_str()
            .unwrap();
        values[id] = json!(value);
        for mode in ["unique", "standard", "none"] {
            let change = json!({"table_id":table,"revision":revision,"change":{"operation":"set_column_index","column_id":id,"mode":mode}});
            assert!(
                writer
                    .call_tool(tool("edit_internal_table", change.clone()))
                    .await
                    .failed()
            );
            let response = manager
                .call_tool(tool("edit_internal_table", change))
                .await
                .unwrap()
                .structured_content
                .unwrap();
            assert_eq!(
                response["schema"]["columns"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap()["index_mode"],
                mode
            );
            revision += 1;
        }
    }
    let mut filters = vec![];
    for (kind, settings, entries) in [
        ("tags", json!(null), json!(["alpha", "a,b"])),
        (
            "multi_select",
            json!({"type":"multi_select","options":[{"key":"red","label":"Red"}]}),
            json!(["red"]),
        ),
    ] {
        let change = json!({"operation":"add_column","column":{"name":kind,"kind":kind,"settings":settings}});
        let schema = manager
            .call_tool(tool(
                "edit_internal_table",
                json!({"table_id":table,"revision":revision,"change":change}),
            ))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        revision += 1;
        let id = schema["schema"]["columns"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["id"]
            .as_str()
            .unwrap();
        let change = json!({"operation":"set_column_index","column_id":id,"mode":"standard"});
        manager
            .call_tool(tool(
                "edit_internal_table",
                json!({"table_id":table,"revision":revision,"change":change}),
            ))
            .await
            .unwrap();
        revision += 1;
        filters.push(json!({"column":id,"operator":"contains_all","value":entries}));
        values[id] = entries;
    }
    let mut combined = json!({"table_id":table,"revision":revision,"change":{
        "operation":"add_column","column":{"name":"SKU","kind":"external_id"},"index_mode":"unique"
    }});
    for name in ["SKU", "Item number"] {
        assert!(
            writer
                .call_tool(tool("edit_internal_table", combined.clone()))
                .await
                .tool_error()
                .to_string()
                .contains("tables:manage")
        );
        // The unchanged revision shows that the rejected call saved nothing.
        let response = manager
            .call_tool(tool("edit_internal_table", combined))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let column = response["schema"]["columns"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(column["name"], name);
        let mode = if name == "SKU" { "unique" } else { "standard" };
        assert_eq!(column["index_mode"], mode);
        revision += 1;
        combined = json!({"table_id":table,"revision":revision,"change":{
            "operation":"update_column","column_id":column["id"],"name":"Item number","index_mode":"standard"
        }});
    }
    let contact = writer
        .call_tool(tool(
            "edit_internal_row",
            json!({"table_id":table,"change":{"operation":"create","cells":{"values":values}}}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(contact["values"], values);
    let result = reader
        .call_tool(tool(
            "list_internal_rows",
            json!({"table_id":table,"query":{"filters":filters}}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(result["rows"], json!([contact]));
    reader.cancel().await.unwrap();
    manager.cancel().await.unwrap();
    outsider.cancel().await.unwrap();
    server.abort();
}
