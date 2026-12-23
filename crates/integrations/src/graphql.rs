use std::sync::Arc;

use async_trait::async_trait;
use serde_json::json;
use wormation_nodes::{
    CredentialField, HTTP_CREDENTIALS, Node, NodeContext, NodeDescriptor, NodeError, NodeResult,
    Registry,
};

pub(super) fn register(registry: &mut Registry) {
    let transport = registry.get("core.http").expect("built-in HTTP Request");
    registry.register(Arc::new(Graphql { transport }));
}

struct Graphql {
    transport: Arc<dyn Node>,
}

#[async_trait]
impl Node for Graphql {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: "integration.graphql".into(),
            display_name: "GraphQL".into(),
            category: "Integrations".into(),
            description: "Posts a GraphQL operation with an optional HTTP credential.".into(),
            icon: "brand:graphql".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"operation","label":"Operation","type":"select","options":[{"value":"execute","label":"Execute operation"}],"default":"execute"},
                {"name":"credential","label":"Credential","type":"credential","required":false},
                {"name":"baseUrl","label":"API base URL","type":"string","default":"","runtimeExpression":false},
                {"name":"query","label":"Query parameters","type":"keyValue","templateKeyValues":true},
                {"name":"body","label":"JSON payload","type":"code","expression":true,"default":"{}"}
            ]}),
            credentials: &[CredentialField {
                field: "credential",
                types: HTTP_CREDENTIALS,
                required: false,
            }],
        }
    }

    #[tracing::instrument(target = "wormation", name = "integration.operation", skip_all,
        fields(wormation.integration.operation = "execute"))]
    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let config = ctx.config;
        if config["operation"].as_str().unwrap_or("execute") != "execute" {
            return Err(NodeError::Config("select a supported operation".into()));
        }
        let base = config["baseUrl"]
            .as_str()
            .unwrap_or_default()
            .trim_end_matches('/');
        let parsed = url::Url::parse(base)
            .map_err(|_| NodeError::Config("enter a valid API base URL".into()))?;
        if !matches!(parsed.scheme(), "http" | "https")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(NodeError::Config(
                "use an HTTP(S) API base URL without credentials, query, or fragment".into(),
            ));
        }
        let credential = config["credential"].as_str().unwrap_or_default();
        let request = json!({
            "url": base, "method": "POST", "responseFormat": "json",
            "authMode": if credential.is_empty() { "none" } else { "credential" },
            "credential": credential, "bodyType": "json",
            "body": config["body"].as_str().unwrap_or("{}"),
            "query": config["query"].as_array().cloned().unwrap_or_default(),
        });
        self.transport
            .execute(NodeContext {
                config: &request,
                ..ctx
            })
            .await
    }
}
