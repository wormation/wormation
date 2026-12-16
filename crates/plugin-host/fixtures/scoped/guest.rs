use serde_json::{Value, json};
use wormation_plugin_sdk::guest_v3::{self as api, *};

struct Scoped;
impl api::exports::wormation::node::node::Guest for Scoped {
    fn descriptors() -> Vec<Descriptor> {
        [("test.download",Capability::BinaryDownload),("test.upload",Capability::BinaryUpload),("test.notify",Capability::Approval)]
            .into_iter().map(|(kind,cap)|Descriptor{
                kind:kind.into(),display_name:kind.into(),description:"Exercise a scoped host operation".into(),
                category:"Examples".into(),icon:"file".into(),inputs:vec!["main".into()],outputs:vec!["main".into()],
                dynamic_outputs:false,automatic_retry:kind=="test.download",requires:vec![cap],
                config_schema:json!({"fields":[
                    {"name":"approvalNodeId","type":"string","label":"Approval","runtimeExpression":false},
                    {"name":"channelId","type":"string","label":"Channel","runtimeExpression":false}
                ]}).to_string()
            }).collect()
    }

    fn output_ports(_: String, _: String) -> Vec<String> {
        vec!["main".into()]
    }

    fn execute(kind: String, ctx: Context) -> Result<NodeResult, NodeError> {
        let origin = Source {
            port: "main".into(),
            index: 0,
        };
        let req = host::HttpRequest {
            method: if kind == "test.download" {
                "GET"
            } else {
                "POST"
            }
            .into(),
            url: "https://scoped.example/file".into(),
            headers: vec![],
            body: None,
            timeout_ms: 5000,
            max_response_bytes: 5000000,
        };
        let item = match kind.as_str() {
            "test.download" => {
                let file = host::download(&req).map_err(NodeError::Execution)?;
                format!(r#"{{"binary":{file}}}"#)
            }
            "test.upload" => {
                let items: Value = serde_json::from_str(&ctx.inputs[0].items).unwrap();
                let id = items[0]["binary"]["id"].as_str().unwrap();
                let reply = host::upload(
                    &req,
                    &origin,
                    id,
                    r#"{"mediaType":"application/octet-stream","metadata":{"name":"fixture.bin"}}"#,
                )
                .map_err(NodeError::Execution)?;
                json!({"status":reply.status}).to_string()
            }
            "test.notify" => {
                let body = r#"{"actions":[{"$approval":"approve"},{"$approval":"reject"}]}"#;
                let reply = host::notify_approval(body).map_err(NodeError::Execution)?;
                assert!(host::notify_approval(body).is_err());
                reply
            }
            _ => return Err(NodeError::Config("unknown fixture".into())),
        };
        Ok(NodeResult::Output(vec![Outcome::Item(OutputItem {
            origin: Some(origin),
            port: "main".into(),
            item,
        })]))
    }
}
api::export_v3!(Scoped with_types_in api);
