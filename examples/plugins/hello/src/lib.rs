#[cfg(target_arch = "wasm32")]
mod component {
    use serde_json::{Value, json};
    use wormation_plugin_sdk::guest::{self, Context, Descriptor, NodeError, NodeResult};

    struct Hello;

    impl guest::exports::wormation::node::node::Guest for Hello {
        fn descriptors() -> Vec<Descriptor> {
            let hello = Descriptor {
                kind: "example.hello".into(),
                display_name: "Hello Plugin".into(),
                category: "Examples".into(),
                description: "Adds a greeting to each incoming item.".into(),
                icon: "message-square".into(),
                inputs: vec!["main".into()],
                outputs: vec!["main".into()],
                dynamic_outputs: true,
                config_schema: json!({ "fields": fields() }).to_string(),
            };
            vec![
                #[cfg(feature = "multi-export-fixture")]
                Descriptor {
                    kind: "example.greeting".into(),
                    display_name: "Another greeting".into(),
                    ..hello.clone()
                },
                hello,
            ]
        }

        fn output_ports(_: String, config: String) -> Vec<String> {
            let config = serde_json::from_str(&config).unwrap_or(Value::Null);
            vec![port(&config).into()]
        }

        fn execute(_: String, ctx: Context) -> Result<NodeResult, NodeError> {
            let config = guest::parse_config(&ctx)?;
            #[cfg(feature = "contract-fixture")]
            if let Some(result) = exercise(&config, ctx.resumed)? {
                return Ok(result);
            }
            let greeting = config
                .get("greeting")
                .and_then(Value::as_str)
                .unwrap_or("Hello");
            let mut items: Vec<Value> = match ctx.inputs.iter().find(|port| port.port == "main") {
                Some(port) => serde_json::from_str(&port.items)
                    .map_err(|error| NodeError::Execution(error.to_string()))?,
                None => Vec::new(),
            };
            for item in &mut items {
                let object = item
                    .as_object_mut()
                    .ok_or_else(|| NodeError::Execution("expected an object item".into()))?;
                object.insert("greeting".into(), json!(greeting));
            }
            Ok(NodeResult::Output(vec![guest::PortItems {
                port: port(&config).into(),
                items: Value::Array(items).to_string(),
            }]))
        }
    }

    fn fields() -> Vec<Value> {
        #[allow(unused_mut)]
        let mut fields = vec![
            json!({"name": "greeting", "label": "Greeting", "type": "string", "default": "Hello"}),
            json!({"name": "port", "label": "Output port", "type": "string", "default": "main"}),
        ];
        #[cfg(feature = "large-form")]
        {
            fields.extend((1..=180).map(|n| {
                json!({"name": format!("option{n}"), "label": format!("Option {n}"), "type": "string",
                    "description": "Optional setting of the Größe group. Leave it empty to use the default."})
            }));
            fields.extend([
                json!({"name": "warehouse", "label": "Warehouse code", "type": "string", "required": true,
                    "description": "Code of the warehouse that ships the order."}),
                json!({"name": "priority", "label": "Priority", "type": "select", "required": true,
                    "options": [{"value": "p1", "label": "Express"}, {"value": "p2", "label": "Standard"}]}),
            ]);
        }
        fields
    }

    fn port(config: &Value) -> &str {
        config.get("port").and_then(Value::as_str).unwrap_or("main")
    }

    #[cfg(feature = "contract-fixture")]
    fn exercise(config: &Value, resumed: bool) -> Result<Option<NodeResult>, NodeError> {
        match config.get("exercise").and_then(Value::as_str) {
            // Only the contract fixture exposes the guest's view of a test draft.
            Some("inspect-config") => guest::main(vec![config.clone()]).map(Some),
            Some("state") => {
                use std::sync::atomic::{AtomicU32, Ordering};
                static CALLS: AtomicU32 = AtomicU32::new(0);
                let count = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
                guest::main(vec![json!({"call": count})]).map(Some)
            }
            Some("fuel") => loop {
                std::hint::black_box(42);
            },
            Some("trap") => core::arch::wasm32::unreachable(),
            Some("memory") => {
                let mut allocation = Vec::<u8>::new();
                allocation
                    .try_reserve_exact(512 * 1024 * 1024)
                    .map_err(|error| NodeError::Execution(error.to_string()))?;
                Err(NodeError::Execution(
                    "guest reserved more than its memory limit".into(),
                ))
            }
            Some("output") => {
                guest::main(vec![json!({"large": "x".repeat(2 * 1024 * 1024)})]).map(Some)
            }
            Some("suspend") if !resumed => {
                Ok(Some(NodeResult::Suspend("2000-01-01T00:00:00Z".into())))
            }
            Some("http") => {
                let url = config["url"]
                    .as_str()
                    .ok_or_else(|| NodeError::Config("missing URL".into()))?;
                let response = guest::wormation::node::host::http_fetch(
                    &guest::wormation::node::host::HttpRequest {
                        method: "GET".into(),
                        url: url.into(),
                        headers: vec![],
                        body: None,
                    },
                )
                .map_err(NodeError::Execution)?;
                guest::main(vec![json!({"status": response.status})]).map(Some)
            }
            _ => Ok(None),
        }
    }

    guest::export!(Hello with_types_in guest);
}
