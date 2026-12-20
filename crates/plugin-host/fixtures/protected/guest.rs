use serde_json::{Value, json};
use wormation_plugin_sdk::guest_v3::{self as api, *};

struct Protected;
impl api::exports::wormation::node::node::Guest for Protected {
    fn descriptors() -> Vec<Descriptor> {
        [
            ("declare", "declareRepoRunner"),
            ("exchange", "exchange"),
            ("issue", "userCreateToken"),
            ("runner", "registerRepoRunner"),
            ("secret", "updateRepoSecret"),
            ("verify", "verifyToken"),
        ]
        .into_iter()
        .map(|(name, action)| Descriptor {
            kind: format!("test.{name}"),
            display_name: format!("Protected {name}"),
            description: "Test protected HTTP".into(),
            category: "Examples".into(),
            icon: "key".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            automatic_retry: false,
            requires: vec![Capability::Http],
            config_schema:
                json!({"fields":[],"protectedHttp":action,"requiredHttpCredential":true})
                    .to_string(),
        })
        .collect()
    }

    fn output_ports(_: String, _: String) -> Vec<String> {
        vec!["main".into()]
    }

    fn execute(kind: String, ctx: Context) -> Result<NodeResult, NodeError> {
        let config: Value = serde_json::from_str(&ctx.config).unwrap();
        assert!(config.get("credential").is_none() && config.get("binding").is_none());
        let name = config["name"].as_str().unwrap();
        let root = config["baseUrl"].as_str().unwrap();
        let (method, path, body) = match kind.as_str() {
            "test.declare" => (
                "POST",
                "/api/actions/runner.v1.RunnerService/Declare".into(),
                Some(json!({"version":"wormation","labels":[]})),
            ),
            "test.secret" => (
                "PUT",
                format!("/api/v1/repos/team/tools/actions/secrets/{name}"),
                Some(json!({})),
            ),
            "test.issue" => (
                "POST",
                "/api/v1/users/fixture/tokens".into(),
                Some(json!({"name":name,"scopes":["read:user"]})),
            ),
            "test.runner" => (
                "POST",
                "/api/v1/repos/team/tools/actions/runners".into(),
                Some(json!({"name":name})),
            ),
            "test.exchange" => ("POST", "/exchange".into(), Some(json!({}))),
            _ => ("GET", "/api/v1/user".into(), None),
        };
        let inputs: Vec<Value> = serde_json::from_str(&ctx.inputs[0].items).unwrap();
        for input in inputs {
            let mut req = host::HttpRequest {
                method: method.into(),
                url: format!("{root}{path}"),
                headers: vec![],
                body: body.as_ref().map(|v| serde_json::to_vec(v).unwrap()),
                timeout_ms: 5000,
                max_response_bytes: 8192,
            };
            match input["try"].as_str() {
                Some("route") => req.url = req.url.replace("team/tools", "team/other"),
                Some("inject") => req.body = Some(br#"{"data":"override"}"#.to_vec()),
                Some("header") => req.headers.push(("x-test".into(), "value".into())),
                _ => {}
            }
            let response = host::http_fetch(&req).map_err(NodeError::Execution)?;
            assert!(response.headers.is_empty());
            let text = String::from_utf8(response.body).unwrap();
            assert!(!text.contains("canary") && !text.contains("token") && !text.contains("sha1"));
        }
        Ok(NodeResult::Output(vec![]))
    }
}
api::export_v3!(Protected with_types_in api);
