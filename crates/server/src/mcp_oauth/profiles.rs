use wormation_auth::Scope;
use wormation_mcp::ManagementTool;

const INSPECT: &[&str] = &[
    "get_management_context",
    "list_flows",
    "list_flow_folders",
    "list_flow_icon_choices",
    "list_flow_subflows",
    "get_data_flow_map",
    "list_schedules",
    "get_flow",
    "list_node_types",
    "get_flow_authoring_guide",
    "search_documentation",
    "find_flow_examples",
    "get_flow_example",
    "describe_node_type",
    "preview_mapping",
    "preview_document",
    "preview_log",
    "validate_flow",
];
const EDIT: &[&str] = &[
    "create_flow",
    "patch_flow",
    "update_flow_tags",
    "compile_grpc_definition",
];
const RUNS: &[&str] = &[
    "list_runs",
    "list_executions",
    "get_execution_statistics",
    "get_run",
    "list_run_trace",
    "list_run_logs",
    "get_node_data",
];
const DEBUG: &[&str] = &[
    "run_flow",
    "get_agent_preview",
    "retry_run",
    "cancel_run",
    "continue_run",
];
const RELEASE: &[&str] = &["publish_flow", "activate_flow", "deactivate_flow"];
const TABLES: &[&str] = &[
    "get_management_context",
    "list_internal_tables",
    "list_internal_table_folders",
    "list_table_icon_choices",
    "get_internal_table",
    "list_internal_table_views",
    "list_internal_rows",
    "export_internal_table_rows",
    "get_internal_row",
];

pub(super) struct Profile<'a> {
    pub name: &'static str,
    pub description: &'static str,
    pub tools: Vec<&'a str>,
    pub scopes: Vec<Scope>,
}

// Scope requirements come from the same catalogue as dispatch, including
// WORMATION_PUBLISH_ADMIN_ONLY. Never offer an incomplete profile.
pub(super) fn profiles(tools: &[ManagementTool]) -> Vec<Profile<'_>> {
    let requirements: std::collections::HashMap<_, _> = tools
        .iter()
        .map(|tool| (tool.name.as_str(), tool.scopes.as_slice()))
        .collect();
    let definitions = [
        (
            "Inspect flows",
            "Read flows, look up nodes and validate drafts.",
            INSPECT.to_vec(),
        ),
        (
            "Edit drafts",
            "Create and edit drafts, update tags and compile local gRPC definitions.",
            [INSPECT, EDIT].concat(),
        ),
        (
            "Inspect runs",
            "Read history, statistics, logs and potentially sensitive node data.",
            [&["get_management_context"][..], RUNS].concat(),
        ),
        (
            "Run and debug",
            "Edit drafts, inspect previews and control runs. Runs can change external systems.",
            [INSPECT, EDIT, RUNS, DEBUG].concat(),
        ),
        (
            "Release flows",
            "Publish and change live triggers. First activation can publish a draft.",
            [INSPECT, RELEASE].concat(),
        ),
        (
            "Inspect tables",
            "Read table schemas, folders and saved views, and read or export rows.",
            TABLES.to_vec(),
        ),
        (
            "Admin",
            "All management tools, including production changes and permanent deletion. Tenant admins and owners only.",
            tools.iter().map(|t| t.name.as_str()).collect(),
        ),
    ];
    definitions
        .into_iter()
        .filter_map(|(name, description, names)| {
            let mut required = std::collections::BTreeSet::new();
            for id in &names {
                required.extend(*requirements.get(id)?);
            }
            Some(Profile {
                name,
                description,
                tools: names,
                scopes: required.into_iter().collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_coverage_and_publication_policy() {
        let mut tools = wormation_mcp::management_tools();
        assert_eq!(
            tools.len(),
            165,
            "Review each changed tool for inclusion in the six narrower profiles before updating the catalogue count"
        );
        for publish in [Scope::FlowsWrite, Scope::Admin] {
            tools
                .iter_mut()
                .find(|t| t.name == "publish_flow")
                .unwrap()
                .scopes = vec![publish];
            let profiles = profiles(&tools);
            assert_eq!(profiles.len(), 7);
            for (p, count) in profiles.iter().zip([18, 22, 8, 34, 21, 9, tools.len()]) {
                assert_eq!(p.tools.len(), count, "{}", p.name);
                assert_eq!(
                    p.tools.contains(&"list_schedules"),
                    p.tools.contains(&"get_flow")
                );
                assert_eq!(
                    p.tools.contains(&"get_data_flow_map"),
                    p.tools.contains(&"get_flow")
                );
                assert_eq!(
                    p.tools
                        .iter()
                        .collect::<std::collections::HashSet<_>>()
                        .len(),
                    count
                );
                assert_eq!(
                    p.scopes.contains(&Scope::Admin),
                    p.name == "Admin" || (p.name == "Release flows" && publish == Scope::Admin)
                );
                assert_eq!(p.scopes.contains(&Scope::FlowsPurge), p.name == "Admin");
                for tool in [
                    "clear_node_cache",
                    "list_kv_keys",
                    "get_kv_key",
                    "set_kv_key",
                    "delete_kv_key",
                    "query_dashboard_kv_panels",
                    "get_ai_overview",
                    "list_used_models",
                    "list_ai_model_references",
                    "get_ai_usage_details",
                    "preview_revision_cleanup",
                    "clean_up_revisions",
                    "preview_execution_cleanup",
                    "clean_up_executions",
                    "review_built_in_upgrade",
                    "apply_built_in_upgrade",
                    "discard_package_draft",
                    "list_package_deployments",
                    "review_package_dependencies",
                    "clean_up_package_executions",
                    "review_package_update",
                    "update_package",
                ] {
                    assert_eq!(p.tools.contains(&tool), p.name == "Admin");
                }
            }
            let admin = profiles.last().unwrap();
            let mut advertised = super::super::SCOPES.map(|(scope, _)| scope);
            advertised.sort_unstable();
            assert_eq!(admin.scopes, advertised);
            assert!(tools.iter().all(|t| admin.tools.contains(&t.name.as_str())));
        }
    }
}
