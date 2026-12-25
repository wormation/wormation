use super::*;

/// Both behaviors run the same restricted guest. Only v2 changes decoded numbers.
pub(super) struct CodeV2(pub Arc<ComponentNode>);

#[async_trait]
impl Node for CodeV2 {
    fn runtime_kind(&self) -> &'static str {
        self.0.runtime_kind()
    }

    fn descriptor(&self) -> NodeDescriptor {
        self.0.descriptor()
    }

    fn output_ports(&self, config: &Value) -> Vec<String> {
        self.0.output_ports(config)
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        self.0.check_config(config)
    }

    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let mut result = self.0.execute(ctx).await?;
        if let NodeResult::Output(ports) = &mut result {
            for value in ports.values_mut().flatten() {
                normalize(value);
            }
        }
        Ok(result)
    }
}

fn normalize(value: &mut Value) {
    match value {
        Value::Object(fields) => fields.values_mut().for_each(normalize),
        Value::Array(items) => items.iter_mut().for_each(normalize),
        _ => wormation_expr::normalize_whole_number(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wormation_credentials::NoCredentials;
    use wormation_nodes::RunInfo;

    async fn run(
        node: &dyn Node,
        mode: &str,
        source: &str,
        items: Value,
    ) -> Result<Vec<Value>, String> {
        let result = node
            .execute(NodeContext {
                node_id: "validateId",
                config: &json!({"mode":mode, "source":source}),
                inputs: PortItems::from([("main".into(), serde_json::from_value(items).unwrap())]),
                run: RunInfo {
                    timezone: Default::default(),
                    tenant_id: None,
                    run_id: "code-test",
                    manual: true,
                    input: &Value::Null,
                    variables: &Value::Null,
                },
                resumed: false,
                credentials: &NoCredentials,
                collect_item_errors: false,
                cancellation: CancellationToken::new(),
                node_outputs: None,
                lineage: None,
                ai: None,
            })
            .await
            .map_err(|e| e.to_string())?;
        let NodeResult::Output(mut ports) = result else {
            panic!("expected output")
        };
        Ok(ports.remove("main").unwrap_or_default())
    }

    #[tokio::test]
    async fn code_component_contract() {
        // The native test workspace has no WASI guest. CI builds it before this test.
        let Some(path) = std::env::var_os("E2E_CODE_COMPONENT") else {
            assert!(
                std::env::var_os("CI").is_none(),
                "CI must supply E2E_CODE_COMPONENT for the Code contract"
            );
            return;
        };
        let runtime = Runtime::new(Limits::default(), Default::default(), None).unwrap();
        let mut registry = Registry::default();
        runtime
            .register_code(
                &mut registry,
                &read_component(Path::new(&path)).unwrap(),
                HashSet::new(),
            )
            .unwrap();
        assert_eq!(registry.capabilities(), ["core.code@1", "core.code@2"]);
        assert_eq!(registry.insertion_version("core.code"), None);
        registry.enable_versioned_writes();
        assert_eq!(registry.insertion_version("core.code"), Some(2));
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../examples/node-smoke-tests/fixtures/62-code-bookmark.json"
        ))
        .unwrap();
        let script = fixture["flows"][0]["definition"]["nodes"][1]["config"]["source"]
            .as_str()
            .unwrap();
        let input = json!([{"bookmark_id":1484}]);
        for version in [None, Some(1), Some(2)] {
            let node = registry.lookup("core.code", version).unwrap();
            assert_eq!(node.runtime_kind(), "wasm");
            let out = run(&*node, "all", script, input.clone()).await.unwrap();
            assert_eq!(
                out[0]["id"].to_string(),
                if version == Some(2) { "1484" } else { "1484.0" }
            );
            // Expression randomness needs the guest's WASI random source.
            let random = run(
                &*node,
                "all",
                "return [{code:expr('randomString',6,'digits'),pages:expr('range',0,200,100)}];",
                input.clone(),
            )
            .await
            .unwrap();
            assert_eq!(random[0]["code"].as_str().unwrap().len(), 6);
            assert_eq!(random[0]["pages"].as_array().unwrap().len(), 3);
            let each = run(
                &*node,
                "each",
                "return {id:Number($json.bookmark_id)};",
                json!([{"bookmark_id":1543.0}]),
            )
            .await
            .unwrap();
            assert_eq!(
                each[0]["id"].to_string(),
                if version == Some(2) { "1543" } else { "1543.0" }
            );
        }
        let node = registry.lookup("core.code", Some(2)).unwrap();
        let node = node.as_ref();
        let slugs = run(
            node,
            "each",
            "return {slug:expr('slug',$json.title,'de')};",
            json!([{"title":"Grüße aus Köln"}]),
        )
        .await
        .unwrap();
        assert_eq!(slugs[0]["slug"], "gruesse-aus-koeln");
        for (raw, id) in [
            (json!("1484"), 1484),
            (json!("1484.00"), 1484),
            (json!(1543), 1543),
            (json!(1543.0), 1543),
        ] {
            let out = run(node, "all", script, json!([{"bookmark_id":raw}]))
                .await
                .unwrap();
            assert_eq!(out[0]["id"].as_i64(), Some(id));
        }
        for item in [
            json!({}),
            json!({"bookmark_id":null}),
            json!({"bookmark_id":0}),
            json!({"bookmark_id":-1}),
            json!({"bookmark_id":1543.7}),
            json!({"bookmark_id":"1484x0"}),
            json!({"bookmark_id":9007199254740992_u64}),
        ] {
            let err = run(node, "all", script, json!([item])).await.unwrap_err();
            assert!(err.contains("Invalid Linkding bookmark ID"), "{err}");
        }
        let two = json!([{"n":1543.0},{"n":1484}]);
        assert!(
            run(node, "all", script, two.clone())
                .await
                .unwrap_err()
                .contains("Expected one bookmark")
        );
        let rows = run(
            node,
            "each",
            "return {id:Number($json.n), i:$index, count:items.length};",
            two.clone(),
        )
        .await
        .unwrap();
        assert_eq!(
            rows,
            [
                json!({"id":1543,"i":0,"count":2}),
                json!({"id":1484,"i":1,"count":2})
            ]
        );
        let filtered = run(
            node,
            "all",
            "return items.filter(x=>x.n>1000).map(x=>({id:x.n}));",
            json!([{"n":1543.0},{"n":0},{"n":1484}]),
        )
        .await
        .unwrap();
        assert_eq!(filtered, [json!({"id":1543}), json!({"id":1484})]);
        assert!(
            run(node, "all", "return [];", input.clone())
                .await
                .unwrap()
                .is_empty()
        );
        let nested = run(
            node,
            "all",
            "return [{data:{ids:[-0,-2.0,1543.7,2147483648,9007199254740991,-9007199254740991,
                9007199254740992,-9007199254740992,'001543']}}];",
            input.clone(),
        )
        .await
        .unwrap();
        assert_eq!(
            nested[0]["data"]["ids"],
            json!([
                0,
                -2,
                1543.7,
                2147483648_i64,
                9007199254740991_i64,
                -9007199254740991_i64,
                9007199254740992.0,
                -9007199254740992.0,
                "001543"
            ])
        );
        for (mode, source, expected) in [
            ("each", script, "Each item: item 0"),
            ("all", "return {};", "All items"),
            ("all", "return [{},null];", "item 1"),
            ("all", "let n = 1;", "All items"),
            ("each", "return;", "item 0"),
            ("all", "return (;", "SyntaxError"),
            ("all", "throw new Error('test failure');", "test failure"),
            ("all", "while (true) {}", "loop"),
            ("all", &" ".repeat(65537), "64 KiB"),
        ] {
            let error = run(node, mode, source, input.clone()).await.unwrap_err();
            assert!(
                error.to_lowercase().contains(&expected.to_lowercase()),
                "{source:.40}: {error}"
            );
        }
        editor_contract(node).await;
    }

    /// Error positions, examples and suggested names must match the editor.
    async fn editor_contract(node: &dyn Node) {
        for (mode, input) in [("all", "items"), ("each", "$json")] {
            for (source, location) in [
                ("return (;".into(), "at line 1, col 9"),
                ("const a = 1;\nreturn (;".into(), "at line 2, col 9"),
                ("throw new Error('x');".into(), "Error: x (unknown at :1:7)"),
                (
                    "const a = 1;\nthrow new Error('x');".into(),
                    "Error: x (unknown at :2:7)",
                ),
                (format!("return {input}.a.b;"), "(unknown at :1:"),
                (
                    format!("const a = 1;\nreturn {input}.a.b;"),
                    "(unknown at :2:",
                ),
                (
                    "throw new Error('kept at line 1, col 99');".into(),
                    "Error: kept at line 1, col 99 (unknown at :1:7)",
                ),
            ] {
                let error = run(node, mode, &source, json!([{}])).await.unwrap_err();
                assert!(error.contains(location), "{mode}: {source}: {error}");
            }
            let source = format!("return {input}; // trailing comment");
            assert!(run(node, mode, &source, json!([{}])).await.is_ok());
        }

        let contract: Value = serde_json::from_str(include_str!(
            "../../../admin-ui/src/flow/fields/codeContract.json"
        ))
        .unwrap();
        for example in contract["examples"].as_array().unwrap() {
            let source = example["code"].as_str().unwrap();
            let modes = match example["mode"].as_str().unwrap() {
                "dynamic" => vec!["all", "each"],
                mode => vec![mode],
            };
            for mode in modes {
                for items in [json!([]), json!([{"a":1}]), json!([{"a":1},{}])] {
                    let result = run(node, mode, source, items).await;
                    assert!(result.is_ok(), "{mode}: {source}: {result:?}");
                }
            }
        }
        let check = format!(
            "const {{globals, members, unavailable}} = {contract};
             const samples = {{array: [], string: '', number: 0, object: {{}}}};
             return [{{
               missing: [
                 ...Object.entries(globals).flatMap(([name, keys]) => {{
                   const value = globalThis[name];
                   return value === undefined ? [name] : keys.filter(key => value[key] === undefined).map(key => name + '.' + key);
                 }}),
                 ...Object.entries(members).flatMap(([type, keys]) => keys.filter(key => samples[type][key] === undefined)),
               ],
               available: unavailable.filter(name => globalThis[name] !== undefined),
             }}];"
        );
        assert_eq!(
            run(node, "all", &check, json!([{}])).await.unwrap(),
            [json!({"missing":[],"available":[]})]
        );
    }
}
