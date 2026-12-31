use std::sync::Arc;

use async_trait::async_trait;
use redis::{
    AsyncConnectionConfig, Client, ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo,
    aio::MultiplexedConnection,
};
use serde_json::json;
use wormation_credentials::Resolved;
use wormation_expr::render_string;
use wormation_nodes::{
    CredentialField, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, Registry,
};

struct Redis;

pub fn register(registry: &mut Registry) {
    registry.register(Arc::new(Redis));
}

async fn connect(credential: &Resolved) -> Result<MultiplexedConnection, String> {
    let host = super::field(credential, "host")?.to_owned();
    let port = super::port(credential, "redis")?;
    let address = if super::tls(credential)? {
        ConnectionAddr::TcpTls {
            host,
            port,
            insecure: false,
            tls_params: None,
        }
    } else {
        ConnectionAddr::Tcp(host, port)
    };
    let database = credential
        .public
        .get("database")
        .filter(|value| !value.is_empty())
        .map_or(Ok(0_i64), |value| value.parse::<i64>())
        .map_err(|_| "invalid Redis database index")?;
    if database < 0 {
        return Err("invalid Redis database index".into());
    }
    let mut redis = RedisConnectionInfo::default().set_db(database);
    if let Ok(user) = super::field(credential, "username") {
        redis = redis.set_username(user);
    }
    if let Some(password) = credential.secrets.get("password") {
        redis = redis.set_password(password);
    }
    let address = address
        .into_connection_info()
        .map_err(|_| "invalid Redis connection configuration")?;
    let client = Client::open(address.set_redis_settings(redis))
        .map_err(|_| "invalid Redis connection configuration")?;
    client
        .get_multiplexed_async_connection_with_config(
            &AsyncConnectionConfig::new()
                .set_connection_timeout(Some(super::TIMEOUT))
                .set_response_timeout(Some(super::TIMEOUT)),
        )
        .await
        .map_err(|error| credential.secrets.redact(&error.to_string()))
}

pub async fn test(credential: &Resolved) -> Result<(), String> {
    let mut conn = connect(credential).await?;
    redis::cmd("PING")
        .query_async::<String>(&mut conn)
        .await
        .map_err(|error| credential.secrets.redact(&error.to_string()))?;
    Ok(())
}

#[async_trait]
impl Node for Redis {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: "integration.redis".into(),
            display_name: "Redis / Valkey".into(),
            category: "Integrations".into(),
            description: "Read, write or delete keys through an encrypted credential.".into(),
            icon: "brand:redis".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"credential","label":"Redis credential","type":"credential","required":true},
                {"name":"operation","label":"Operation","type":"select","default":"get",
                 "options":[{"value":"get","label":"Get"},{"value":"set","label":"Set"},{"value":"delete","label":"Delete"}]},
                {"name":"key","label":"Key","type":"string","expression":true,"required":true},
                {"name":"value","label":"Value","type":"text","expression":true,"showIf":{"field":"operation","values":["set"]}},
                {"name":"expires","label":"Expiry (seconds; 0 = none)","type":"number","default":0,
                 "showIf":{"field":"operation","values":["set"]}}
            ]}),
            credentials: &[CredentialField {
                field: "credential",
                types: &["redis"],
                required: true,
            }],
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let operation = ctx.config["operation"].as_str().unwrap_or("get");
        let command = match operation {
            "get" => "GET",
            "set" => "SET",
            "delete" => "DEL",
            _ => return Err(NodeError::Config("select a Redis operation".into())),
        };
        let key = ctx.config["key"]
            .as_str()
            .filter(|key| !key.is_empty())
            .ok_or_else(|| NodeError::Config("fill in `key`".into()))?;
        let value = ctx.config["value"].as_str().unwrap_or("");
        let expires = ctx.config["expires"].as_u64().unwrap_or_default();
        let credential = super::credential(&ctx, "redis").await?;
        let mut conn = connect(&credential).await.map_err(NodeError::Execution)?;
        let items = ctx.take_main();
        let scope = ctx.scope();
        let mut output = Vec::new();
        let mut errors = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let scope = scope.item(item, &items, index);
            let result = async {
                let key = render_string(key, &scope).map_err(|error| error.to_string())?;
                let mut cmd = redis::cmd(command);
                cmd.arg(&key);
                let result = match operation {
                    "get" => cmd
                        .query_async::<Option<String>>(&mut conn)
                        .await
                        .map(|value| json!({"key": key, "value": value})),
                    "set" => {
                        cmd.arg(render_string(value, &scope).map_err(|error| error.to_string())?);
                        if expires != 0 {
                            cmd.arg("EX").arg(expires);
                        }
                        cmd.query_async::<()>(&mut conn)
                            .await
                            .map(|()| json!({"key":key,"stored":true}))
                    }
                    _ => cmd
                        .query_async::<u64>(&mut conn)
                        .await
                        .map(|count| json!({"key":key,"removed":count})),
                };
                result.map_err(|error| credential.secrets.redact(&error.to_string()))
            }
            .await;
            match result {
                Ok(value) => output.push(value),
                Err(error) => ctx.item_error(&mut errors, index, item, error)?,
            }
        }
        Ok(NodeResult::with_errors(
            PortItems::from([("main".into(), output)]),
            errors,
        ))
    }
}
