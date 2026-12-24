use serde_json::{Value, json};
use wormation_plugin_sdk::{
    forms::{Field, dependent_option, option, schema},
    guest_v3::{self as api, *},
};

struct Choices;
impl api::exports::wormation::node::node::Guest for Choices {
    fn descriptors() -> Vec<Descriptor> {
        let fields = [
            Field::resource(vec![
                option("issues", "Issues"),
                option("pulls", "Pull requests"),
            ])
            .default_value("issues")
            .searchable()
            .render(),
            Field::operation(vec![
                dependent_option("listIssues", "List issues", &["issues"], &[]),
                dependent_option("listPulls", "List pull requests", &["pulls"], &["PR"]),
                dependent_option("count", "Count", &["issues", "pulls"], &[]),
            ])
            .searchable()
            .depends_on("resource")
            .required(true)
            .render(),
            Field::identifier("repo", "Repository")
                .lookup("repositories", None)
                .render(),
            Field::identifier("branch", "Branch")
                .lookup("branches", Some("repo"))
                .render(),
            Field::text("label", "Label")
                .lookup("labels", Some("repo"))
                .render(),
            Field::text("labelId", "Label ID")
                .lookup("labelIds", Some("repo"))
                .render(),
        ];
        vec![Descriptor {
            kind: "fixture.choices".into(),
            display_name: "Choice fixture".into(),
            category: "Examples".into(),
            description: "Test local search and authorized field choices".into(),
            icon: "list".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            automatic_retry: false,
            requires: vec![Capability::Http],
            config_schema: schema(json!({"fields": fields,"requiredHttpCredential":true,"forgeCredential":"forgejoApi"})).unwrap().to_string(),
        }, Descriptor {
            kind: "fixture.projects".into(),
            display_name: "Project fixture".into(),
            category: "Examples".into(),
            description: "Select a project ID".into(),
            icon: "list".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            automatic_retry: false,
            requires: vec![Capability::Http],
            config_schema: schema(json!({"fields":[
                Field::identifier("project","Project").lookup("projects",None).render(),
                Field::text("group","Group").render(), Field::text("entry","Entry").render(),
                Field::text("projects","Other project").render()
            ],"lookups":{
              "projects":{"path":"/other","items":"","label":["/name"],"value":"/id"},
              "entry":{
                "path":"/projects/{project}/entries","items":"/rows",
                "query":{"group":{"field":"group","optional":true}},
                "page":{"cursor":"after","next":"/next"},
                "label":["/title","/slug"],"value":"/id","detail":"/locale"
            }}})).unwrap().to_string(),
        }]
    }

    fn output_ports(_: String, _: String) -> Vec<String> {
        vec!["main".into()]
    }

    fn execute(kind: String, ctx: Context) -> Result<NodeResult, NodeError> {
        if kind == "fixture.projects" {
            return Ok(NodeResult::Output(vec![]));
        }
        let config: Value = serde_json::from_str(&ctx.config).unwrap();
        let action = config["operation"].as_str().unwrap();
        let branch = config["branch"].as_str().unwrap();
        if !branch
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'/')
        {
            return Err(NodeError::Config("invalid fixture branch".into()));
        }
        let response = host::http_fetch(&host::HttpRequest {
            method: "GET".into(),
            url: format!(
                "https://choices.example/sub/api/v1/{action}?branch={}",
                branch.replace('/', "%2F")
            ),
            headers: vec![],
            body: None,
            timeout_ms: 5000,
            max_response_bytes: 4096,
        })
        .map_err(NodeError::Execution)?;
        let rows: Vec<Value> = serde_json::from_slice(&response.body).unwrap();
        Ok(NodeResult::Output(
            rows.into_iter()
                .map(|row| {
                    Outcome::Item(OutputItem {
                        port: "main".into(),
                        origin: Some(Source {
                            port: "main".into(),
                            index: 0,
                        }),
                        item: row.to_string(),
                    })
                })
                .collect(),
        ))
    }
}
api::export_v3!(Choices with_types_in api);
