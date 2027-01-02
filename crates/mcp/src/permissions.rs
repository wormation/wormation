//! Minimum scopes for discovery. Handlers still check argument-specific access.
use axum::http::request::Parts;
use rmcp::ErrorData;
use wormation_auth::{Principal, Scope, publish_scope};

pub struct ManagementTool {
    pub name: String,
    pub description: String,
    pub scopes: Vec<Scope>,
    pub category: &'static str,
}

// Keep the reviewed names enumerable so tests can also catch stale permissions.
macro_rules! reviewed_tools {
    ($($($name:literal)|+ => $policy:expr),+ $(,)?) => {
        pub(super) fn requirements(name: &str) -> Option<(&'static str, Vec<Scope>)> {
            use Scope::*;
            Some(match name {
                $($($name)|+ => $policy,)+
                _ => return None,
            })
        }

        #[test]
        fn every_registered_tool_has_one_reviewed_policy() {
            let mut reviewed = vec![$($($name,)+)+];
            reviewed.sort_unstable();
            assert!(reviewed.windows(2).all(|pair| pair[0] != pair[1]));
            let mut registered: Vec<_> = crate::tools::registered_tools()
                .into_iter().map(|t| t.name.into_owned()).collect();
            registered.sort_unstable();
            assert_eq!(reviewed, registered);
        }
    };
}

reviewed_tools! {
        "get_management_context" | "search_tenant" => ("Discovery", vec![]),
        "list_node_types"
        | "get_flow_authoring_guide"
        | "search_documentation"
        | "find_flow_examples"
        | "get_flow_example"
        | "describe_node_type"
        | "list_flows"
        | "list_flow_folders"
        | "list_flow_icon_choices"
        | "list_flow_subflows"
        | "get_flow"
        | "validate_flow"
        | "preview_mapping"
        | "preview_document"
        | "review_plugin_upgrade"
        | "review_built_in_upgrade"
        | "list_plugin_upgrade_flows"
        | "get_event_trigger_health"
        | "list_webhook_endpoints"
        | "list_schedules"
        | "list_node_updates"
        | "get_data_flow_map"
        | "preview_flow_purge"
        | "get_retention"
        | "preview_revision_cleanup"
        | "list_workflow_variables"
        | "preview_log"
        | "get_workflow_variable" => ("Flow details and previews", vec![FlowsRead]),
        "agent_library" => ("Agent skills", vec![FlowsRead]),
        "create_flow"
        | "patch_flow"
        | "archive_flow"
        | "restore_archived_flow"
        | "move_flow"
        | "move_flows"
        | "save_flow_folder"
        | "delete_flow_folder"
        | "update_flow_tags"
        | "update_flow_icon"
        | "clear_node_dedup_data"
        | "clear_node_cache"
        | "set_workflow_variable"
        | "delete_workflow_variable"
        | "list_environments"
        | "list_environment_variables"
        | "suggest_mapping"
        | "clean_up_revisions"
        | "update_retention" => ("Manage flows", vec![FlowsWrite]),
        "activate_flow" | "deactivate_flow" => ("Production", vec![FlowsWrite]),
        "publish_flow" => ("Production", vec![publish_scope()]),
        "list_native_references" => ("Production", vec![FlowsRead, FlowsWrite, RunsRead]),
        "list_published_fleet" | "list_flow_health" => ("Production", vec![FlowsRead, RunsRead]),
        "get_run"
        | "list_run_trace"
        | "list_run_logs"
        | "list_runs"
        | "list_executions"
        | "get_execution_statistics"
        | "preview_execution_cleanup"
        | "get_node_data" => ("Run data", vec![RunsRead]),
        "clean_up_executions" => ("Run data", vec![RunsRead, Admin]),
        "run_flow" | "retry_run" | "cancel_run" | "continue_run" => ("Run control", vec![RunsExecute]),
        "get_agent_preview" => ("Run data", vec![FlowsWrite, RunsExecute, RunsRead]),
        "decide_agent_tool" => ("Run control", vec![FlowsWrite, RunsExecute]),
        "prepare_trigger_sample"
        | "get_trigger_sample"
        | "cancel_trigger_sample"
        | "test_package_member" => ("Testing", vec![FlowsWrite, RunsExecute]),
        "test_package_member_node" => ("Testing", vec![FlowsWrite, RunsExecute, CredentialsRead]),
        "list_library_packages" | "list_package_releases" | "list_package_deployments" => ("Packages", vec![FlowsRead]),
        "review_package_dependencies" => ("Packages", vec![FlowsWrite, RunsRead]),
        "clean_up_package_executions" => ("Packages", vec![FlowsWrite, RunsRead, Admin]),
        "list_library_drafts"
        | "manage_package_draft"
        | "discard_package_draft"
        | "review_package"
        | "review_package_member_test"
        | "export_package"
        | "import_package"
        | "publish_package" => ("Packages", vec![FlowsWrite]),
        "deprecate_package" | "delete_package_release" | "review_package_update" | "update_package" => ("Packages", {
            let mut scopes = vec![FlowsWrite, publish_scope()];
            scopes.dedup();
            scopes
        }),
        "list_credentials" | "begin_graphql_schema" | "get_graphql_schema" =>
            ("Credentials", vec![CredentialsRead]),
        "try_mcp_tool" | "begin_grpc_reflection" | "get_grpc_reflection" => (
            "Credentials",
            vec![CredentialsRead, FlowsWrite, RunsExecute],
        ),
        "check_mcp_bindings"
        | "get_ai_overview"
        | "list_used_models"
        | "list_ai_model_references"
        | "get_ai_usage_details"
        | "list_credential_flows"
        | "apply_plugin_upgrade"
        | "apply_built_in_upgrade"
        | "review_plugin_replacement" =>
            ("Credentials", vec![CredentialsRead, FlowsRead, FlowsWrite]),
        "compile_grpc_definition" => ("Manage flows", vec![FlowsWrite]),
        "browse_remote_directory"
        | "lookup_plugin_choices"
        | "begin_database_catalog"
        | "get_database_catalog"
        | "discover_mcp_tools" => ("Credentials", vec![CredentialsRead, FlowsWrite]),
        "list_internal_tables"
        | "list_table_icon_choices"
        | "get_internal_table"
        | "list_internal_table_folders"
        | "list_internal_rows"
        | "export_internal_table_rows"
        | "list_internal_table_views"
        | "get_internal_row" => ("Tables", vec![TablesRead]),
        "preview_internal_table_import"
        | "import_internal_table_rows"
        | "create_internal_table_view"
        | "delete_internal_table_view"
        | "edit_internal_row" => ("Tables", vec![TablesWrite]),
        "edit_internal_table"
        | "save_internal_table_folder"
        | "delete_internal_table_folder"
        | "move_internal_table" => ("Tables", vec![TablesManage]),
        "list_kv_keys" | "get_kv_key" => ("Key-Value Store", vec![KvRead]),
        "set_kv_key" | "delete_kv_key" => ("Key-Value Store", vec![KvRead,KvWrite]),
        "query_dashboard_kv_panels" => ("Dashboards", vec![DashboardsRead, KvRead]),
        "list_dashboards"
        | "get_dashboard"
        | "query_dashboard_panel"
        | "get_dashboard_query_result" => ("Dashboards", vec![DashboardsRead]),
        "save_dashboard"
        | "delete_dashboard"
        | "preview_dashboard_panel" => ("Dashboards", vec![DashboardsWrite]),
        "browse_dev_plugin_directories" | "reload_dev_plugin" | "list_dev_plugins" =>
            ("Development plugins", vec![Admin]),
        "list_curated_plugins"
        | "browse_github_plugins"
        | "browse_instance_plugins"
        | "browse_public_github_plugins"
        | "get_marketplace_plugin_listing"
        | "open_github_plugin"
        | "get_github_plugin_listing"
        | "inspect_plugin_removal"
        | "remove_unused_plugin" => ("Plugin administration", vec![Admin]),
        "list_plugin_credentials" | "review_plugin_credentials" =>
            ("Plugin administration", vec![Admin, CredentialsRead]),
        "create_environment" | "set_environment_protection" => ("Environments", vec![Admin]),
        "set_environment_variable" => ("Environments", vec![EnvironmentVariablesWrite]),
        "list_workflow_endpoints"
        | "get_workflow_endpoint"
        | "publish_workflow_endpoint"
        | "unpublish_workflow_endpoint" => ("Workflow endpoints", vec![Admin]),
        "purge_archived_flows" => ("Permanent deletion", vec![FlowsPurge]),
}

// Existing admin grants can still use the variable tool. Keep the alternative
// local to this operation; admin is not a wildcard for any other scope.
pub fn satisfies_tool_scope(scope: Scope, allows: impl Fn(Scope) -> bool) -> bool {
    allows(scope) || (scope == Scope::EnvironmentVariablesWrite && allows(Scope::Admin))
}

pub fn management_tools() -> Vec<ManagementTool> {
    static TOOLS: std::sync::LazyLock<Vec<(String, String)>> = std::sync::LazyLock::new(|| {
        super::tools::registered_tools()
            .into_iter()
            .map(|t| {
                (
                    t.name.to_string(),
                    t.description.unwrap_or_default().to_string(),
                )
            })
            .collect()
    });
    let mut tools: Vec<_> = TOOLS
        .iter()
        .filter_map(|(name, description)| {
            let (category, scopes) = requirements(name)?;
            Some(ManagementTool {
                name: name.clone(),
                description: description.clone(),
                scopes,
                category,
            })
        })
        .collect();
    tools.sort_by(|a, b| (a.category, &a.name).cmp(&(b.category, &b.name)));
    tools
}

#[derive(Clone)]
pub(crate) struct Policy {
    pub tools: Option<Vec<String>>,
    pub tenant_name: String,
}

impl Policy {
    pub fn permits(&self, principal: &Principal, name: &str) -> bool {
        self.tools
            .as_ref()
            .is_none_or(|tools| tools.iter().any(|t| t == name))
            && requirements(name).is_some_and(|(_, scopes)| {
                scopes
                    .iter()
                    .all(|s| satisfies_tool_scope(*s, |scope| principal.allows(scope)))
            })
    }
}

pub(crate) fn policy(parts: &Parts) -> Result<&Policy, ErrorData> {
    parts
        .extensions
        .get()
        .ok_or_else(|| ErrorData::invalid_request("missing MCP policy", None))
}

pub(crate) fn require_tool(parts: &Parts, name: &str) -> Result<(), ErrorData> {
    let policy = policy(parts)?;
    let principal = parts
        .extensions
        .get::<Principal>()
        .ok_or_else(|| ErrorData::invalid_request("authentication required", None))?;
    if policy.tools.is_none() || policy.permits(principal, name) {
        return Ok(());
    }
    let scopes = requirements(name)
        .map(|(_, s)| s.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    Err(ErrorData::invalid_request(
        format!(
            "Tool unavailable. Check your tenant role and authorize again with the tool enabled. Required scopes: {scopes}"
        ),
        None,
    ))
}

#[test]
fn admin_dispatch_requires_both_tool_and_scope() {
    use wormation_auth::{ApiToken, Role};
    use wormation_db::Uuid;
    let catalogue = management_tools();
    let names: Vec<_> = catalogue.iter().map(|t| t.name.clone()).collect();
    let (mut parts, _) = axum::http::Request::new(()).into_parts();
    parts.extensions.insert(Principal {
        user_id: Some(Uuid::new_v4()),
        tenant_id: Uuid::new_v4(),
        email: String::new(),
        display_name: String::new(),
        api_token: Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: Scope::ALL.into(),
        }),
        role: Role::Admin,
        super_admin: false,
    });
    parts.extensions.insert(Policy {
        tenant_name: String::new(),
        tools: Some(names),
    });
    fn token(parts: &mut Parts) -> &mut ApiToken {
        parts
            .extensions
            .get_mut::<Principal>()
            .unwrap()
            .api_token
            .as_mut()
            .unwrap()
    }
    for tool in &catalogue {
        require_tool(&parts, &tool.name).unwrap();
        for &scope in &tool.scopes {
            token(&mut parts).scopes.remove(&scope);
            if scope == Scope::EnvironmentVariablesWrite {
                require_tool(&parts, &tool.name).unwrap();
                token(&mut parts).scopes.remove(&Scope::Admin);
            }
            assert!(require_tool(&parts, &tool.name).is_err(), "{}", tool.name);
            token(&mut parts).scopes.insert(Scope::Admin);
            token(&mut parts).scopes.insert(scope);
        }
    }
    parts.extensions.get_mut::<Policy>().unwrap().tools = Some(vec![]);
    for tool in &catalogue {
        assert!(require_tool(&parts, &tool.name).is_err(), "{}", tool.name);
    }
}
