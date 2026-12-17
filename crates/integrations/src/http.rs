use std::sync::Arc;

use async_trait::async_trait;
use serde_json::json;
use wormation_nodes::{
    CredentialField, HTTP_CREDENTIALS, Node, NodeContext, NodeDescriptor, NodeError, NodeResult,
    forge_types,
};

#[cfg(test)]
mod tests;

const AUTH: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: HTTP_CREDENTIALS,
    required: true,
}];

const GITHUB_AUTH: &[CredentialField] = &[CredentialField {
    types: &forge_types("githubApi"),
    ..AUTH[0]
}];
const GITLAB_AUTH: &[CredentialField] = &[CredentialField {
    types: &forge_types("gitlabApi"),
    ..AUTH[0]
}];
const FORGEJO_AUTH: &[CredentialField] = &[CredentialField {
    types: &forge_types("forgejoApi"),
    ..AUTH[0]
}];
const OPTIONAL_AUTH: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: HTTP_CREDENTIALS,
    required: false,
}];
const TELEGRAM_AUTH: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: &["telegramBot"],
    required: true,
}];

#[derive(Clone, Copy)]
struct Operation {
    id: &'static str,
    label: &'static str,
    method: &'static str,
    path: &'static str,
}

fn get(id: &'static str, label: &'static str, path: &'static str) -> Operation {
    Operation {
        id,
        label,
        method: "GET",
        path,
    }
}

fn post(id: &'static str, label: &'static str, path: &'static str) -> Operation {
    Operation {
        id,
        label,
        method: "POST",
        path,
    }
}

struct Service {
    kind: &'static str,
    name: &'static str,
    origin: &'static str,
    operations: Vec<Operation>,
    transport: Arc<dyn Node>,
}

/// Brand glyph shown for each service (see `admin-ui/src/lib/brand-icons`).
fn brand_icon(kind: &str) -> &'static str {
    match kind {
        "integration.slack" => "brand:slack",
        "integration.discord" => "brand:discord",
        "integration.telegram" => "brand:telegram",
        "integration.notion" => "brand:notion",
        "integration.airtable" => "brand:airtable",
        "integration.sheets" => "brand:google-sheets",
        "integration.gmail" => "brand:gmail",
        "integration.github" => "brand:github",
        "integration.gitlab" => "brand:gitlab",
        "integration.forgejo" => "brand:forgejo",
        "integration.graphql" => "brand:graphql",
        _ => "globe",
    }
}

pub fn register(registry: &mut wormation_nodes::Registry) {
    let transport = registry
        .get("core.http")
        .expect("built-in HTTP Request must be registered");
    let integrations = [
        (
            "integration.slack",
            "Slack",
            "https://slack.com",
            vec![
                post("send", "Send message", "/api/chat.postMessage"),
                get("channels", "List channels", "/api/conversations.list"),
            ],
        ),
        (
            "integration.discord",
            "Discord",
            "https://discord.com",
            vec![post(
                "send",
                "Send to channel",
                "/api/v10/channels/{channel}/messages",
            )],
        ),
        (
            "integration.telegram",
            "Telegram",
            "https://api.telegram.org",
            vec![post("send", "Send message", "/sendMessage")],
        ),
        (
            "integration.notion",
            "Notion",
            "https://api.notion.com",
            vec![
                post("create", "Create page", "/v1/pages"),
                get("page", "Get page", "/v1/pages/{page}"),
                post("search", "Search pages", "/v1/search"),
            ],
        ),
        (
            "integration.airtable",
            "Airtable",
            "https://api.airtable.com",
            vec![
                get("list", "List records", "/v0/{base}/{table}"),
                post("create", "Create records", "/v0/{base}/{table}"),
            ],
        ),
        (
            "integration.sheets",
            "Google Sheets",
            "https://sheets.googleapis.com",
            vec![
                get(
                    "read",
                    "Read cells",
                    "/v4/spreadsheets/{spreadsheet}/values/{range}",
                ),
                post(
                    "append",
                    "Append rows",
                    "/v4/spreadsheets/{spreadsheet}/values/{range}:append",
                ),
            ],
        ),
        (
            "integration.gmail",
            "Gmail",
            "https://gmail.googleapis.com",
            vec![
                get("list", "List messages", "/gmail/v1/users/me/messages"),
                get(
                    "message",
                    "Get message",
                    "/gmail/v1/users/me/messages/{message}",
                ),
                post("send", "Send message", "/gmail/v1/users/me/messages/send"),
            ],
        ),
        (
            "integration.github",
            "GitHub",
            "https://api.github.com",
            vec![
                get(
                    "issues",
                    "List issues",
                    "/repos/{owner}/{repository}/issues",
                ),
                post(
                    "createIssue",
                    "Create issue",
                    "/repos/{owner}/{repository}/issues",
                ),
                get(
                    "pullRequests",
                    "List pull requests",
                    "/repos/{owner}/{repository}/pulls",
                ),
            ],
        ),
        (
            "integration.gitlab",
            "GitLab",
            "https://gitlab.com",
            vec![
                get("issues", "List issues", "/api/v4/projects/{project}/issues"),
                post(
                    "createIssue",
                    "Create issue",
                    "/api/v4/projects/{project}/issues",
                ),
                get(
                    "pullRequests",
                    "List merge requests",
                    "/api/v4/projects/{project}/merge_requests",
                ),
            ],
        ),
        (
            "integration.forgejo",
            "Forgejo",
            "",
            vec![
                get(
                    "issues",
                    "List issues",
                    "/api/v1/repos/{owner}/{repository}/issues",
                ),
                post(
                    "createIssue",
                    "Create issue",
                    "/api/v1/repos/{owner}/{repository}/issues",
                ),
                get(
                    "pullRequests",
                    "List pull requests",
                    "/api/v1/repos/{owner}/{repository}/pulls",
                ),
                get(
                    "repository",
                    "Get repository",
                    "/api/v1/repos/{owner}/{repository}",
                ),
                get(
                    "pullRequest",
                    "Get pull request",
                    "/api/v1/repos/{owner}/{repository}/pulls/{number}",
                ),
                get(
                    "file",
                    "Read repository file",
                    "/api/v1/repos/{owner}/{repository}/raw",
                ),
            ],
        ),
        (
            "integration.graphql",
            "GraphQL",
            "",
            vec![post("execute", "Execute operation", "")],
        ),
    ];
    for (kind, name, origin, operations) in integrations {
        registry.register(Arc::new(Service {
            kind,
            name,
            origin,
            operations,
            transport: transport.clone(),
        }));
    }
}

fn parameters(path: &str) -> impl Iterator<Item = &str> {
    path.split('{')
        .skip(1)
        .filter_map(|segment| segment.split_once('}').map(|(name, _)| name))
}

#[async_trait]
impl Node for Service {
    fn descriptor(&self) -> NodeDescriptor {
        let operations: Vec<_> = self
            .operations
            .iter()
            .map(|op| json!({"value":op.id,"label":op.label}))
            .collect();
        let credentials = match self.kind {
            "integration.github" => GITHUB_AUTH,
            "integration.gitlab" => GITLAB_AUTH,
            "integration.forgejo" => FORGEJO_AUTH,
            "integration.telegram" => TELEGRAM_AUTH,
            "integration.graphql" => OPTIONAL_AUTH,
            _ => AUTH,
        };
        let mut fields = vec![
            json!({"name":"operation","label":"Operation","type":"select","options":operations,"default":self.operations[0].id}),
            json!({"name":"credential","label":"Credential","type":"credential","required":credentials[0].required}),
            json!({"name":"baseUrl","label":"API base URL","type":"string","default":self.origin,"runtimeExpression":false}),
        ];
        let mut parameters_for_ops = std::collections::BTreeMap::<_, Vec<_>>::new();
        for operation in &self.operations {
            for name in parameters(operation.path) {
                parameters_for_ops
                    .entry(name)
                    .or_default()
                    .push(operation.id);
            }
        }
        fields.extend(parameters_for_ops.into_iter().map(|(name, operations)| {
            json!({
                "name": name, "label": name, "type":"string", "expression":true, "required":true,
                "showIf":{"field":"operation","values":operations}
            })
        }));
        if self.kind == "integration.forgejo" {
            fields.extend([
                json!({"name":"filePath","label":"File path","type":"string","expression":true,"required":true,"showIf":{"field":"operation","values":["file"]}}),
                json!({"name":"ref","label":"Ref (optional)","type":"string","expression":true,"showIf":{"field":"operation","values":["file"]}}),
            ]);
        }
        let mut query = json!({
            "name":"query","label":"Query parameters","type":"keyValue","templateKeyValues":true
        });
        if self.kind == "integration.forgejo" {
            let operations: Vec<_> = self
                .operations
                .iter()
                .filter(|op| op.id != "file")
                .map(|op| op.id)
                .collect();
            query["showIf"] = json!({"field":"operation","values":operations});
        }
        fields.push(query);
        if self.operations.iter().any(|op| op.method == "POST") {
            fields.push(json!({"name":"body","label":"JSON payload","type":"code","expression":true,"default":"{}"}));
        }
        NodeDescriptor {
            kind: self.kind.into(),
            display_name: self.name.into(),
            category: "Integrations".into(),
            description: "Calls the service API using an origin-bound HTTP credential.".into(),
            icon: brand_icon(self.kind).into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields": fields}),
            credentials,
        }
    }

    #[tracing::instrument(target = "wormation", name = "integration.operation", skip_all,
        fields(wormation.integration.operation = tracing::field::Empty))]
    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let config = ctx.config;
        let operation = config["operation"]
            .as_str()
            .unwrap_or(self.operations[0].id);
        let operation = self
            .operations
            .iter()
            .find(|candidate| candidate.id == operation)
            .ok_or_else(|| NodeError::Config("select a supported operation".into()))?;
        tracing::Span::current().record("wormation.integration.operation", operation.id);
        let base = config["baseUrl"]
            .as_str()
            .unwrap_or(self.origin)
            .trim_end_matches('/');
        let parsed = url::Url::parse(base)
            .map_err(|_| NodeError::Config("enter a valid API base URL".into()))?;
        if !matches!(parsed.scheme(), "http" | "https")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || (self.kind == "integration.forgejo" && base.contains("{{"))
        {
            return Err(NodeError::Config(
                "use an HTTP(S) API base URL without credentials, query, or fragment".into(),
            ));
        }
        let segments = operation
            .path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(|segment| {
                let Some((prefix, placeholder)) = segment.split_once('{') else {
                    return Ok(segment.to_owned());
                };
                let (name, suffix) = placeholder.split_once('}').expect("valid operation path");
                let value = config[name]
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| NodeError::Config(format!("fill in `{name}`")))?;
                Ok(format!("{prefix}{value}{suffix}"))
            })
            .collect::<Result<Vec<_>, NodeError>>()?;
        let mut query = config["query"].as_array().cloned().unwrap_or_default();
        let forgejo_file = self.kind == "integration.forgejo" && operation.id == "file";
        let file_path = if forgejo_file {
            let path = config["filePath"]
                .as_str()
                .filter(|path| !path.is_empty())
                .ok_or_else(|| NodeError::Config("enter a repository file path".into()))?;
            query.clear();
            if let Some(reference) = config["ref"].as_str().filter(|value| !value.is_empty()) {
                query.push(json!({"name":"ref","value":reference}));
            }
            Some(path)
        } else {
            None
        };
        if self.kind == "integration.sheets"
            && operation.id == "append"
            && !query
                .iter()
                .any(|entry| entry["name"] == "valueInputOption")
        {
            query.push(json!({"name":"valueInputOption","value":"RAW"}));
        }
        let mut headers = Vec::new();
        if self.kind == "integration.notion" {
            headers.push(json!({"name":"Notion-Version","value":"2022-06-28"}));
        }
        let body = config["body"].as_str().unwrap_or("{}");
        let credential = config["credential"].as_str().unwrap_or_default();
        let request = json!({
            "url": base, "method": operation.method,
            "pathSegments": segments, "pathTail": file_path,
            "authMode": if credential.is_empty() && self.kind == "integration.graphql" { "none" } else { "credential" },
            "credential": credential, "responseFormat": if forgejo_file { "binary" } else { "json" },
            "bodyType": if operation.method == "POST" { "json" } else { "none" },
            "body": body, "query": query, "headers": headers,
        });
        self.transport
            .execute(NodeContext {
                config: &request,
                ..ctx
            })
            .await
    }
}
