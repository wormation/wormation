//! Built-in nodes.

pub(crate) mod agent;
mod ai;
mod approval;
mod basic;
mod compare_datasets;
mod compute_metrics;
mod conditional;
mod conversation;
mod data_ops;
mod decision;
mod document_chunks;
mod document_transform;
mod faker;
mod file_conversion;
mod http;
pub use http::cache::{Lookup, LookupResult};
pub use http::download_metadata;
pub(crate) mod http_auth;
mod internal_table;
mod kv;
pub(crate) mod log;
mod lorem_ipsum;
pub(crate) mod mapping;
pub(crate) mod mcp;
mod mcp_tool;
mod merge;
pub(crate) mod network;
mod oauth1;
pub(crate) mod parsers;
mod screen_text;
mod set;
mod shell;
mod state;
mod subflow;
mod text_file;
mod transform;
mod triggers;
mod vector;
mod wait;
mod workflow_git;
mod workspace;

use std::sync::Arc;

use serde_json::Value;

pub use http::{HttpOptions, is_public};
pub use shell::SHELL_KIND;

use crate::{BuiltinOptions, MAIN, NodeDescriptor, Registry};

pub fn register(registry: &mut Registry, options: &BuiltinOptions) {
    registry.register(Arc::new(network::Diagnostics::new(options)));
    registry.register(Arc::new(basic::Start));
    registry.register(Arc::new(conversation::Conversation));
    registry.register(Arc::new(conversation::Reply));
    registry.register(Arc::new(workspace::WorkspaceFiles));
    registry.register(Arc::new(workflow_git::WorkflowGit));
    registry.register(Arc::new(triggers::Webhook(1)));
    registry
        .register_version(2, Arc::new(triggers::Webhook(2)))
        .expect("Webhook v2");
    registry.register(Arc::new(triggers::GitHubIssues));
    registry.register(Arc::new(triggers::Cron));
    registry.register(Arc::new(triggers::ErrorTrigger));
    registry.register(Arc::new(triggers::Respond));
    registry.register(Arc::new(subflow::Start));
    registry.register(Arc::new(subflow::Execute));
    registry.register(Arc::new(subflow::InlineLoop(1)));
    registry.register(Arc::new(subflow::Cache));
    registry
        .register_version(2, Arc::new(subflow::InlineLoop(2)))
        .expect("Loop v2");
    registry.register(Arc::new(subflow::Group));
    registry.register(Arc::new(subflow::CallPackage));
    registry.register(Arc::new(basic::NoOp));
    registry.register(Arc::new(basic::Link::Out));
    registry.register(Arc::new(basic::Link::In));
    registry.register(Arc::new(basic::Note));
    registry.register(Arc::new(basic::Log { legacy: true }));
    registry
        .register_version(2, Arc::new(basic::Log { legacy: false }))
        .expect("unique Log v2");
    registry
        .register_version(3, Arc::new(log::Log))
        .expect("unique Log v3");
    registry.register(Arc::new(set::Set(1)));
    registry
        .register_version(2, Arc::new(set::Set(2)))
        .expect("Edit Fields v2");
    registry.register(Arc::new(mapping::MapFields(1)));
    registry
        .register_version(2, Arc::new(mapping::MapFields(2)))
        .expect("Map Fields v2");
    registry.register(Arc::new(conditional::If));
    registry.register(Arc::new(conditional::Filter));
    registry.register(Arc::new(conditional::Switch));
    registry.register(Arc::new(merge::Merge));
    registry.register(Arc::new(compare_datasets::CompareDatasets));
    registry.register(Arc::new(transform::SplitOut(1)));
    registry
        .register_version(2, Arc::new(transform::SplitOut(2)))
        .expect("Split Out v2");
    registry.register(Arc::new(transform::Aggregate));
    registry.register(Arc::new(compute_metrics::ComputeMetrics));
    for node in [
        data_ops::DataOp::Text,
        data_ops::DataOp::Math,
        data_ops::DataOp::Regex,
    ] {
        registry.register(Arc::new(node));
    }
    registry
        .register_version(2, Arc::new(data_ops::DataOp::TextV2))
        .expect("Transform Text v2");
    registry.register(Arc::new(transform::Sort));
    registry.register(Arc::new(transform::Limit));
    registry.register(Arc::new(transform::Deduplicate));
    registry.register(Arc::new(state::StateNode::Variable));
    registry.register(Arc::new(kv::KvStore));
    registry.register(Arc::new(state::StateNode::Stack));
    registry.register(Arc::new(transform::DateTime));
    registry.register(Arc::new(faker::Faker));
    registry.register(Arc::new(lorem_ipsum::LoremIpsum));
    parsers::register(registry);
    registry.register(Arc::new(parsers::ParseCalendar(
        options.binary_store.clone(),
    )));
    document_transform::register(registry);
    registry.register(Arc::new(document_chunks::DocumentChunks));
    registry.register(Arc::new(internal_table::InternalTable(1)));
    registry
        .register_version(2, Arc::new(internal_table::InternalTable(2)))
        .expect("Internal Table v2");
    registry
        .register_version(3, Arc::new(internal_table::InternalTable(3)))
        .expect("Internal Table v3");
    registry
        .register_version(4, Arc::new(internal_table::InternalTable(4)))
        .expect("Internal Table v4");
    registry.register(Arc::new(wait::Wait));
    registry.register(Arc::new(approval::Approval(1)));
    registry
        .register_version(2, Arc::new(approval::Approval(2)))
        .expect("Approval v2");
    let http = http::HttpRequest::new(&options.http, options.binary_store.clone());
    registry.register(Arc::new(http.clone()));
    registry
        .register_version(2, Arc::new(http.v2()))
        .expect("HTTP Request v2");
    registry.register(Arc::new(text_file::TextFile(options.binary_store.clone())));
    registry.register(Arc::new(file_conversion::FileConversion(
        options.binary_store.clone(),
    )));
    ai::register(registry, &options.http);
    decision::register(registry, &options.http);
    agent::register(registry, &options.http);
    registry.register(Arc::new(mcp_tool::McpToolCall::new(&options.http)));
    registry.register(Arc::new(screen_text::ScreenText));
    if options.enable_vector_store {
        registry.register(Arc::new(vector::VectorStore));
    }
    if options.enable_shell {
        registry.register(Arc::new(shell::Shell));
    } else {
        registry.disable(
            SHELL_KIND,
            "the Shell Execute node is disabled on this installation \
             (set WORMATION_ENABLE_SHELL_NODE=true on the server and workers)",
        );
    }
}

/// Descriptor with one `main` input and output; adjust fields as needed.
fn descriptor(
    kind: &'static str,
    display_name: &'static str,
    category: &'static str,
    description: &'static str,
    icon: &'static str,
    config_schema: Value,
) -> NodeDescriptor {
    NodeDescriptor {
        kind: kind.into(),
        display_name: display_name.into(),
        category: category.into(),
        description: description.into(),
        icon: icon.into(),
        inputs: vec![MAIN.into()],
        outputs: vec![MAIN.into()],
        dynamic_outputs: false,
        trigger: false,
        config_schema,
        credentials: &[],
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use serde_json::Value;

    use crate::{Items, NodeContext, PortItems, RunInfo};

    pub static RUN_INPUT: Value = Value::Null;

    pub fn ctx<'a>(config: &'a Value, main: Items) -> NodeContext<'a> {
        ctx_ports(config, PortItems::from([(crate::MAIN.to_owned(), main)]))
    }

    pub fn ctx_ports<'a>(config: &'a Value, inputs: PortItems) -> NodeContext<'a> {
        NodeContext {
            node_id: "n",
            config,
            inputs,
            run: RunInfo {
                timezone: chrono_tz::UTC,
                tenant_id: None,
                run_id: "run",
                manual: true,
                input: &RUN_INPUT,
                variables: &RUN_INPUT,
            },
            resumed: false,
            credentials: &wormation_credentials::NoCredentials,
            collect_item_errors: false,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        }
    }

    pub fn port(result: crate::NodeResult, port: &str) -> Items {
        match result {
            crate::NodeResult::Output(mut ports) => ports.remove(port).unwrap_or_default(),
            other => panic!("expected output, got {other:?}"),
        }
    }
}
