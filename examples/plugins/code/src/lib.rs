#[cfg(any(test, target_arch = "wasm32"))]
mod position;

#[cfg(target_arch = "wasm32")]
mod component {
    use super::position::{PREFIX, parse_error, runtime_error};
    use boa_engine::{
        Context as JsContext, JsNativeError, JsResult, JsValue, NativeFunction, Source, js_string,
    };
    use serde_json::{Value, json};
    use wormation_plugin_sdk::guest::{self, Context, Descriptor, NodeError, NodeResult};

    struct Code;

    impl guest::exports::wormation::node::node::Guest for Code {
        fn descriptors() -> Vec<Descriptor> {
            vec![Descriptor {
                kind: "builtin.code".into(),
                display_name: "Code".into(),
                category: "Data".into(),
                description: "Run sandboxed JavaScript to transform items.".into(),
                icon: "code".into(),
                inputs: vec!["main".into()],
                outputs: vec!["main".into()],
                dynamic_outputs: false,
                config_schema: json!({"fields": [
                    {"name":"mode","label":"Mode","type":"select","default":"all","options":[
                        {"value":"all","label":"All items"},{"value":"each","label":"Each item"}
                    ]},
                    {"name":"source","label":"JavaScript","type":"code","default":"return items;"}
                ]})
                .to_string(),
            }]
        }

        fn output_ports(_: String, _: String) -> Vec<String> {
            vec!["main".into()]
        }

        fn execute(_: String, ctx: Context) -> Result<NodeResult, NodeError> {
            let config = guest::parse_config(&ctx)?;
            let source = config["source"]
                .as_str()
                .ok_or_else(|| NodeError::Config("JavaScript source is required".into()))?;
            if source.len() > 64 * 1024 {
                return Err(NodeError::Config("JavaScript source exceeds 64 KiB".into()));
            }
            let mode = config["mode"].as_str().unwrap_or("all");
            let input: Vec<Value> = match ctx.inputs.iter().find(|port| port.port == "main") {
                Some(port) => serde_json::from_str(&port.items)
                    .map_err(|error| NodeError::Execution(error.to_string()))?,
                None => Vec::new(),
            };
            let mut context = JsContext::default();
            context
                .runtime_limits_mut()
                .set_loop_iteration_limit(100_000);
            context
                .register_global_builtin_callable(
                    js_string!("fetch"),
                    1,
                    NativeFunction::from_fn_ptr(fetch),
                )
                .map_err(js_error)?;
            context
                .register_global_builtin_callable(
                    js_string!("expr"),
                    1,
                    NativeFunction::from_fn_ptr(expression_function),
                )
                .map_err(js_error)?;
            // The newline before the brace keeps a trailing line comment valid.
            let program = format!("{PREFIX}{source}\n}})");
            let function = context
                .eval(Source::from_bytes(program.as_bytes()))
                .map_err(|error| NodeError::Execution(parse_error(&error.to_string())))?
                .as_callable()
                .ok_or_else(|| NodeError::Config("expected a JavaScript function body".into()))?;
            let items = match mode {
                "all" => {
                    let input =
                        JsValue::from_json(&Value::Array(input), &mut context).map_err(js_error)?;
                    let returned = function
                        .call(&JsValue::undefined(), &[input], &mut context)
                        .map_err(js_error)?;
                    match returned.to_json(&mut context).map_err(js_error)? {
                        Some(Value::Array(items)) => {
                            if let Some(index) = items.iter().position(|item| !item.is_object()) {
                                return Err(NodeError::Execution(format!(
                                    "All items: output item {index} must be an object. Return an array of objects."
                                )));
                            }
                            items
                        }
                        _ => {
                            return Err(NodeError::Execution(
                                "All items: return an array of objects, for example return items;"
                                    .into(),
                            ));
                        }
                    }
                }
                "each" => {
                    let input_array =
                        JsValue::from_json(&Value::Array(input.clone()), &mut context)
                            .map_err(js_error)?;
                    let mut output = Vec::new();
                    for (index, item) in input.into_iter().enumerate() {
                        let input = JsValue::from_json(&item, &mut context).map_err(js_error)?;
                        let arguments = [input_array.clone(), input, JsValue::from(index as f64)];
                        let returned = function
                            .call(&JsValue::undefined(), &arguments, &mut context)
                            .map_err(js_error)?;
                        match returned.to_json(&mut context).map_err(js_error)? {
                            Some(value @ Value::Object(_)) => output.push(value),
                            _ => {
                                return Err(NodeError::Execution(format!(
                                    "Each item: item {index} must return an object. Use return $json; or switch to All items to return an array."
                                )));
                            }
                        }
                    }
                    output
                }
                _ => {
                    return Err(NodeError::Config(
                        "select all-items or each-item mode".into(),
                    ));
                }
            };
            guest::main(items)
        }
    }

    fn js_error(error: boa_engine::JsError) -> NodeError {
        NodeError::Execution(runtime_error(&error.to_string()))
    }

    fn expression_function(
        _: &JsValue,
        args: &[JsValue],
        ctx: &mut JsContext,
    ) -> JsResult<JsValue> {
        let (name, args) = args
            .split_first()
            .ok_or_else(|| JsNativeError::typ().with_message("expr needs a function name"))?;
        let name = name
            .as_string()
            .ok_or_else(|| JsNativeError::typ().with_message("expr needs a function name"))?;
        let args = args
            .iter()
            .map(|arg| arg.to_json(ctx).map(|value| value.unwrap_or(Value::Null)))
            .collect::<JsResult<Vec<_>>>()?;
        let value =
            wormation_expr::call_function(&name.to_std_string_escaped(), &args, chrono::Utc::now())
                .map_err(|error| JsNativeError::error().with_message(error.to_string()))?;
        JsValue::from_json(&value, ctx)
    }

    fn fetch(_: &JsValue, args: &[JsValue], ctx: &mut JsContext) -> JsResult<JsValue> {
        let url = args
            .first()
            .and_then(JsValue::as_string)
            .ok_or_else(|| JsNativeError::typ().with_message("fetch needs a URL string"))?;
        let reply =
            guest::wormation::node::host::http_fetch(&guest::wormation::node::host::HttpRequest {
                method: "GET".into(),
                url: url.to_std_string_escaped(),
                headers: vec![],
                body: None,
            })
            .map_err(|message| JsNativeError::error().with_message(message))?;
        let body = String::from_utf8(reply.body)
            .map_err(|_| JsNativeError::error().with_message("response is not UTF-8"))?;
        JsValue::from_json(&json!({"status": reply.status, "body": body}), ctx)
    }

    guest::export!(Code with_types_in guest);
}
