use serde_json::json;
use wormation_plugin_sdk::guest_v3::{self as api, *};

struct Records;

impl api::exports::wormation::node::node::Guest for Records {
    fn descriptors() -> Vec<Descriptor> {
        ["test.records", "test.private"]
            .into_iter()
            .map(|kind| Descriptor {
                kind: kind.into(),
                display_name: kind.into(),
                description: "Fetch records with the selected credential".into(),
                category: "Examples".into(),
                icon: "list".into(),
                inputs: vec!["main".into()],
                outputs: vec!["main".into()],
                dynamic_outputs: false,
                automatic_retry: false,
                requires: vec![Capability::Http],
                config_schema: json!({"httpAlternative":kind == "test.records","fields":[]})
                    .to_string(),
            })
            .collect()
    }

    fn output_ports(_: String, _: String) -> Vec<String> {
        vec!["main".into()]
    }

    fn execute(_: String, _: Context) -> Result<NodeResult, NodeError> {
        let response = host::http_fetch(&host::HttpRequest {
            method: "GET".into(),
            url: "https://scoped.example/records".into(),
            headers: vec![],
            body: None,
            timeout_ms: 5000,
            max_response_bytes: 4096,
        })
        .map_err(NodeError::Execution)?;
        Ok(NodeResult::Output(vec![Outcome::Item(OutputItem {
            port: "main".into(),
            origin: Some(Source {
                port: "main".into(),
                index: 0,
            }),
            item: String::from_utf8(response.body).unwrap(),
        })]))
    }
}
api::export_v3!(Records with_types_in api);
