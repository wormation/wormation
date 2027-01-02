//! Request authentication.
//!
//! [`require_auth`] runs in front of every gRPC service (fail-closed): it
//! resolves the session cookie or bearer token to a [`Principal`] in the request
//! extensions, where handlers read it with [`principal`] / [`tenant`].
//! Login, invitation redemption, appearance defaults, and health are public.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{
    HeaderMap, HeaderValue,
    header::{AUTHORIZATION, COOKIE},
};
use axum::middleware::Next;
use axum::response::Response;
use tonic::Status;
pub use wormation_auth::Principal;
use wormation_auth::{AuthIdentity, Scope, UnselectedSession};
use wormation_db::{Uuid, team::AccessChannel};

use crate::AppState;

pub const SESSION_COOKIE: &str = "__Host-rustmation-session";
pub const CSRF_COOKIE: &str = "__Host-rustmation-csrf";
pub const CSRF_HEADER: &str = "x-csrf-token";

fn permitted(path: &str, principal: &Principal) -> bool {
    let session = principal.session_user().is_some();
    let scoped = |scope| principal.allows(scope);
    match path {
        "/wormation.v1.AuthService/GetCurrentUser" => true,
        "/wormation.v1.SearchService/SearchTenant" => principal.search_kinds().next().is_some(),
        "/wormation.v1.AuthService/Logout"
        | "/wormation.v1.AuthService/ListPasskeys"
        | "/wormation.v1.AuthService/BeginPasskeyRegistration"
        | "/wormation.v1.AuthService/FinishPasskeyRegistration"
        | "/wormation.v1.AuthService/RenamePasskey"
        | "/wormation.v1.AuthService/RemovePasskey"
        | "/wormation.v1.AuthService/ListApiTokens"
        | "/wormation.v1.AuthService/ListMcpConnections"
        | "/wormation.v1.AuthService/RestrictMcpConnection"
        | "/wormation.v1.AuthService/IssueApiToken"
        | "/wormation.v1.AuthService/RevokeApiToken"
        | "/wormation.v1.TeamService/ListTenants"
        | "/wormation.v1.TeamService/GetTenantLogo"
        | "/wormation.v1.TeamService/SwitchTenant"
        | "/wormation.v1.TeamService/AcceptInvitation" => session,
        "/wormation.v1.TeamService/CreateTenant"
        | "/wormation.v1.TeamService/StartTenantBackup"
        | "/wormation.v1.TeamService/PreviewTenantDeletion"
        | "/wormation.v1.TeamService/PrepareTenantDeletion"
        | "/wormation.v1.TeamService/ConfirmTenantDeletion"
        | "/wormation.v1.TeamService/GetRecoveryOperation"
        | "/wormation.v1.TeamService/CancelRecoveryOperation"
        | "/wormation.v1.TeamService/ListTenantBackups"
        | "/wormation.v1.TeamService/DownloadTenantBackup"
        | "/wormation.v1.TeamService/UploadTenantBackup"
        | "/wormation.v1.TeamService/ValidateTenantBackup"
        | "/wormation.v1.TeamService/ConfirmTenantRestore"
        | "/wormation.v1.TeamService/ActivateRestoredTenant"
        | "/wormation.v1.TeamService/GetAuthentication"
        | "/wormation.v1.TeamService/ConfigureAuthentication"
        | "/wormation.v1.TeamService/ListInstallationTenants"
        | "/wormation.v1.SystemService/GetSystemStatus"
        | "/wormation.v1.SystemService/ListPluginNetworkRules"
        | "/wormation.v1.SystemService/SavePluginNetworkRule"
        | "/wormation.v1.SystemService/DeletePluginNetworkRule"
        | "/wormation.v1.SystemService/GetChangelog"
        | "/wormation.v1.SystemService/GetUpdateStatus"
        | "/wormation.v1.SystemService/CheckForUpdates"
        | "/wormation.v1.SystemService/ListDeploymentEnvironment"
        | "/wormation.v1.SystemService/ListWorkers"
        | "/wormation.v1.SystemService/SetWorkerPause"
        | "/wormation.v1.SystemService/SetInstallationPause"
        | "/wormation.v1.SystemService/ActivatePluginProtocol"
        | "/wormation.v1.SystemService/SetAppearanceDefaults"
        | "/wormation.v1.SystemService/CreateCustomColorScheme"
        | "/wormation.v1.SystemService/UpdateCustomColorScheme"
        | "/wormation.v1.SystemService/DeleteCustomColorScheme"
        | "/wormation.v1.SystemService/GenerateCustomColorScheme"
        | "/wormation.v1.SystemService/SetInstanceLogo" => installation_admin(principal),
        "/wormation.v1.TeamService/ListTenantIconChoices" => {
            installation_admin(principal) || session && scoped(Scope::Admin)
        }
        "/wormation.v1.TeamService/UpdateTenantProfile"
        | "/wormation.v1.TeamService/SetTenantLogo" => session && scoped(Scope::Admin),
        "/wormation.v1.TeamService/ListMembers"
        | "/wormation.v1.TeamService/SetMember"
        | "/wormation.v1.TeamService/Invite"
        | "/wormation.v1.TeamService/GetLoginPolicy"
        | "/wormation.v1.TeamService/SetLocalLogin"
        | "/wormation.v1.TeamService/ListAuditEvents"
        | "/wormation.v1.WorkflowEndpointService/ListWorkflowEndpoints"
        | "/wormation.v1.WorkflowEndpointService/InspectWorkflowEndpointTarget"
        | "/wormation.v1.WorkflowEndpointService/PublishWorkflowEndpoint"
        | "/wormation.v1.WorkflowEndpointService/UnpublishWorkflowEndpoint"
        | "/wormation.v1.WorkflowEndpointService/ListWorkflowEndpointTokens"
        | "/wormation.v1.WorkflowEndpointService/IssueWorkflowEndpointToken"
        | "/wormation.v1.WorkflowEndpointService/RevokeWorkflowEndpointToken"
        | "/wormation.v1.VersionService/CreateEnvironment"
        | "/wormation.v1.VersionService/SetEnvironmentProtection"
        | "/wormation.v1.VersionService/GetGitConfig"
        | "/wormation.v1.VersionService/SaveGitConfig"
        | "/wormation.v1.VersionService/StartGitSync"
        | "/wormation.v1.VersionService/GetGitSync"
        | "/wormation.v1.CredentialService/CreateCredential"
        | "/wormation.v1.CredentialService/SetMcpPolicy"
        | "/wormation.v1.CredentialService/SetAiBudget"
        | "/wormation.v1.CredentialService/UpdateCredential"
        | "/wormation.v1.CredentialService/DeleteCredential"
        | "/wormation.v1.CredentialService/TestCredential"
        | "/wormation.v1.CredentialService/TestDraftCredential"
        | "/wormation.v1.CredentialService/RecheckWebhookCredential"
        | "/wormation.v1.CredentialService/BeginOAuth"
        | "/wormation.v1.CredentialService/ListSecretManagers"
        | "/wormation.v1.CredentialService/CheckSecretManager"
        | "/wormation.v1.CredentialService/DeleteSecretManager"
        | "/wormation.v1.CredentialService/SaveSecretManager"
        | "/wormation.v1.CredentialService/ListOAuthApps"
        | "/wormation.v1.CredentialService/CreateOAuthApp"
        | "/wormation.v1.CredentialService/UpdateOAuthApp"
        | "/wormation.v1.CredentialService/DeleteOAuthApp"
        | "/wormation.v1.AssistantService/SaveAssistantSettings" => session && scoped(Scope::Admin),
        "/wormation.v1.FlowService/ListenForWebhook"
        | "/wormation.v1.FlowService/GetWebhookListener"
        | "/wormation.v1.FlowService/CancelWebhookListener"
        | "/wormation.v1.RunService/ListApprovals"
        | "/wormation.v1.RunService/GetMyApprovalSummary"
        | "/wormation.v1.RunService/GetNotificationPreferences"
        | "/wormation.v1.RunService/UpdateNotificationPreferences"
        | "/wormation.v1.RunService/GetApprovalReview"
        | "/wormation.v1.RunService/SubmitApprovalDecision"
        | "/wormation.v1.RunService/DecideApproval"
        | "/wormation.v1.WorkflowChatService/ListChatWorkflows"
        | "/wormation.v1.WorkflowChatService/ListConversations"
        | "/wormation.v1.WorkflowChatService/GetConversation"
        | "/wormation.v1.WorkflowChatService/SendChatMessage"
        | "/wormation.v1.WorkflowChatService/DeleteConversation" => {
            session && scoped(Scope::RunsExecute)
        }
        "/wormation.v1.FlowService/GetFlowListViews"
        | "/wormation.v1.FlowService/RememberFlowListView"
        | "/wormation.v1.FlowService/CreateFlowListView"
        | "/wormation.v1.FlowService/UpdateFlowListView"
        | "/wormation.v1.FlowService/DeleteFlowListView" => session && scoped(Scope::FlowsRead),
        "/wormation.v1.AssistantService/GetAssistantSettings"
        | "/wormation.v1.AssistantService/Chat"
        | "/wormation.v1.FlowService/SuggestMapping"
        | "/wormation.v1.AssistantService/ApplyProposal" => session && scoped(Scope::FlowsWrite),
        "/wormation.v1.CredentialService/BeginModelList"
        | "/wormation.v1.CredentialService/WatchCredentialJob" => {
            session && scoped(Scope::CredentialsRead)
        }
        "/wormation.v1.CredentialService/BeginGraphqlSchema"
        | "/wormation.v1.CredentialService/GetGraphqlSchema"
        | "/wormation.v1.CredentialService/BeginGrpcReflection"
        | "/wormation.v1.CredentialService/GetGrpcReflection" => {
            session
                && scoped(Scope::CredentialsRead)
                && scoped(Scope::FlowsWrite)
                && scoped(Scope::RunsExecute)
        }
        "/wormation.v1.CredentialService/InspectGrpcDefinition" => {
            session && scoped(Scope::FlowsWrite)
        }
        "/wormation.v1.PluginService/LookupPluginChoices"
        | "/wormation.v1.CredentialService/BeginDatabaseCatalog"
        | "/wormation.v1.CredentialService/BrowseRemoteDirectory"
        | "/wormation.v1.CredentialService/GetDatabaseCatalog" => {
            session && scoped(Scope::CredentialsRead) && scoped(Scope::FlowsWrite)
        }
        "/wormation.v1.FlowService/ApplyBuiltInUpgrade"
        | "/wormation.v1.FlowService/ApplyPluginUpgrade" => {
            scoped(Scope::FlowsRead) && scoped(Scope::FlowsWrite) && scoped(Scope::CredentialsRead)
        }
        "/wormation.v1.FlowService/ListPluginUpgradeFlows"
        | "/wormation.v1.FlowService/ListFlows"
        | "/wormation.v1.FlowPackageService/ListPackageReleases"
        | "/wormation.v1.FlowPackageService/ListPackageDeployments"
        | "/wormation.v1.FlowPackageService/ListLibraryPackages"
        | "/wormation.v1.FlowService/ListFlowFolders"
        | "/wormation.v1.FlowService/ListFlowSubflows"
        | "/wormation.v1.FlowService/ListFlowIconChoices"
        | "/wormation.v1.FlowService/GetFlow"
        | "/wormation.v1.FlowService/ReviewPluginUpgrade"
        | "/wormation.v1.FlowService/PreviewBuiltInUpgrade"
        | "/wormation.v1.FlowService/ReviewBuiltInUpgrade"
        | "/wormation.v1.FlowService/WatchFlow"
        | "/wormation.v1.FlowService/GetFlowTriggers"
        | "/wormation.v1.FlowService/ListWebhookEndpoints"
        | "/wormation.v1.FlowService/ListSchedules"
        | "/wormation.v1.FlowService/ListNodeUpdates"
        | "/wormation.v1.FlowService/GetDataFlowMap"
        | "/wormation.v1.FlowService/PreviewFlowPurge"
        | "/wormation.v1.FlowService/ListNodeTypes"
        | "/wormation.v1.FlowService/InspectNodePorts"
        | "/wormation.v1.FlowService/InspectNodeConfigs"
        | "/wormation.v1.FlowService/ListExpressionFunctions"
        | "/wormation.v1.VersionService/GetRetention"
        | "/wormation.v1.VersionService/PreviewRevisionCleanup"
        | "/wormation.v1.VersionService/ListWorkflowVariables"
        | "/wormation.v1.VersionService/GetWorkflowVariable"
        | "/wormation.v1.VersionService/ListVersions"
        | "/wormation.v1.VersionService/CompareVersions"
        | "/wormation.v1.FlowService/PreviewDocument"
        | "/wormation.v1.FlowService/PreviewMapping"
        | "/wormation.v1.RunService/PreviewLog"
        | "/wormation.v1.FlowService/PreviewExpression" => scoped(Scope::FlowsRead),
        // The retirement report includes private package member drafts.
        "/wormation.v1.FlowService/ListNativeReferences" => {
            scoped(Scope::FlowsRead) && scoped(Scope::FlowsWrite) && scoped(Scope::RunsRead)
        }
        "/wormation.v1.FlowService/ListPublishedFleet"
        | "/wormation.v1.FlowService/ListFlowHealth" => {
            scoped(Scope::FlowsRead) && scoped(Scope::RunsRead)
        }
        "/wormation.v1.FlowPackageService/ReviewPackageDependencies" => {
            scoped(Scope::FlowsWrite) && scoped(Scope::RunsRead)
        }
        "/wormation.v1.FlowPackageService/CleanUpPackageExecutions" => {
            scoped(Scope::FlowsWrite) && scoped(Scope::RunsRead) && scoped(Scope::Admin)
        }
        "/wormation.v1.FlowService/CreateFlow"
        | "/wormation.v1.FlowPackageService/ListPackageDrafts"
        | "/wormation.v1.FlowPackageService/ListLibraryDrafts"
        | "/wormation.v1.FlowPackageService/GetPackageDraft"
        | "/wormation.v1.FlowPackageService/SavePackageDraft"
        | "/wormation.v1.FlowPackageService/DiscardPackageDraft"
        | "/wormation.v1.FlowPackageService/AddPackageMembers"
        | "/wormation.v1.FlowPackageService/RemovePackageMember"
        | "/wormation.v1.FlowPackageService/ReviewPackage"
        | "/wormation.v1.FlowPackageService/ReviewPackageUpdate"
        | "/wormation.v1.FlowPackageService/UpdatePackage"
        | "/wormation.v1.FlowPackageService/PublishPackage"
        | "/wormation.v1.FlowPackageService/TestPackageDraft"
        | "/wormation.v1.FlowPackageService/ReviewPackageMemberTest"
        | "/wormation.v1.FlowPackageService/TestPackageMember"
        | "/wormation.v1.FlowPackageService/TestPackageMemberNode"
        | "/wormation.v1.FlowPackageService/SeedPackageDraft"
        | "/wormation.v1.FlowPackageService/ExportPackage"
        | "/wormation.v1.FlowPackageService/PreviewPackageImport"
        | "/wormation.v1.FlowPackageService/InstallPackage"
        | "/wormation.v1.FlowPackageService/DeprecatePackage"
        | "/wormation.v1.FlowPackageService/DeletePackageRelease"
        | "/wormation.v1.FlowService/SaveFlow"
        | "/wormation.v1.FlowService/ReviewNodeRename"
        | "/wormation.v1.FlowService/CountNodeDedupData"
        | "/wormation.v1.FlowService/ClearNodeDedupData"
        | "/wormation.v1.FlowService/ClearNodeCache"
        | "/wormation.v1.FlowService/ReviewPluginReplacement"
        | "/wormation.v1.FlowService/SaveFlowFolder"
        | "/wormation.v1.FlowService/DeleteFlowFolder"
        | "/wormation.v1.FlowService/MoveFlow"
        | "/wormation.v1.FlowService/MoveFlows"
        | "/wormation.v1.FlowService/UpdateFlowTags"
        | "/wormation.v1.FlowService/UpdateFlowIcon"
        | "/wormation.v1.FlowService/DeleteFlow"
        | "/wormation.v1.FlowService/ArchiveFlow"
        | "/wormation.v1.FlowService/RestoreArchivedFlow"
        | "/wormation.v1.VersionService/ListEnvironments"
        | "/wormation.v1.VersionService/SetWorkflowVariable"
        | "/wormation.v1.VersionService/DeleteWorkflowVariable"
        | "/wormation.v1.VersionService/ListVariables"
        | "/wormation.v1.VersionService/UpdateRetention"
        | "/wormation.v1.VersionService/CleanUpRevisions"
        | "/wormation.v1.VersionService/RestoreVersion"
        | "/wormation.v1.VersionService/PublishFlow"
        | "/wormation.v1.VersionService/SetFlowActive"
        | "/wormation.v1.FlowService/RotateLegacyWebhookSecret" => scoped(Scope::FlowsWrite),
        "/wormation.v1.VersionService/ExportBundle"
        | "/wormation.v1.VersionService/ImportBundle" => {
            scoped(Scope::Admin) && scoped(Scope::FlowsWrite)
        }
        "/wormation.v1.VersionService/SetVariable" => {
            scoped(Scope::Admin) || scoped(Scope::EnvironmentVariablesWrite)
        }
        "/wormation.v1.FlowService/PurgeArchivedFlows" => scoped(Scope::FlowsPurge),
        "/wormation.v1.KvService/ListKeys"
        | "/wormation.v1.KvService/GetKey"
        | "/wormation.v1.SharedKvService/ListKeys"
        | "/wormation.v1.SharedKvService/GetKey" => scoped(Scope::KvRead),
        "/wormation.v1.KvService/SetKey"
        | "/wormation.v1.KvService/DeleteKey"
        | "/wormation.v1.SharedKvService/SetKey"
        | "/wormation.v1.SharedKvService/DeleteKey" => {
            scoped(Scope::KvRead) && scoped(Scope::KvWrite)
        }
        "/wormation.v1.TableService/ListTables"
        | "/wormation.v1.TableService/ListTableIconChoices"
        | "/wormation.v1.TableService/GetTable"
        | "/wormation.v1.TableService/ListRows"
        | "/wormation.v1.TableService/ListRowsWithFilterGroup"
        | "/wormation.v1.TableService/ExportTableRows"
        | "/wormation.v1.TableService/ListFilterViews"
        | "/wormation.v1.TableService/GetRow"
        | "/wormation.v1.TableService/ListViews" => scoped(Scope::TablesRead),
        "/wormation.v1.TableService/EditRow"
        | "/wormation.v1.TableService/PreviewTableImport"
        | "/wormation.v1.TableService/ImportTableRows"
        | "/wormation.v1.TableService/EditView"
        | "/wormation.v1.TableService/CreateFilterView" => scoped(Scope::TablesWrite),
        "/wormation.v1.TableService/EditTable"
        | "/wormation.v1.TableService/SaveTableFolder"
        | "/wormation.v1.TableService/DeleteTableFolder"
        | "/wormation.v1.TableService/MoveTable" => scoped(Scope::TablesManage),
        "/wormation.v1.DashboardService/ListDashboards"
        | "/wormation.v1.DashboardService/GetDashboard"
        | "/wormation.v1.DashboardService/QueryPanel"
        | "/wormation.v1.DashboardService/QueryKvPanels"
        | "/wormation.v1.DashboardService/GetDashboardQueryResult" => scoped(Scope::DashboardsRead),
        "/wormation.v1.DashboardService/SaveDashboard"
        | "/wormation.v1.DashboardService/DuplicateDashboard"
        | "/wormation.v1.DashboardService/DeleteDashboard"
        | "/wormation.v1.DashboardService/PreviewPanel" => scoped(Scope::DashboardsWrite),
        "/wormation.v1.DashboardService/ListCredentialDashboards" => scoped(Scope::CredentialsRead),
        "/wormation.v1.RunService/GetRun"
        | "/wormation.v1.RunService/ListRuns"
        | "/wormation.v1.RunService/ListExecutions"
        | "/wormation.v1.RunService/PreviewExecutionCleanup"
        | "/wormation.v1.RunService/ListPendingApprovalRuns"
        | "/wormation.v1.RunService/GetExecutionStatistics"
        | "/wormation.v1.RunService/ListRunTrace"
        | "/wormation.v1.RunService/ListRunLogs"
        | "/wormation.v1.RunService/ListChildRuns"
        | "/wormation.v1.RunService/ListAgentSteps"
        | "/wormation.v1.RunService/WatchRun"
        | "/wormation.v1.RunService/GetNodeData"
        | "/wormation.v1.RunService/GetNodePin" => scoped(Scope::RunsRead),
        "/wormation.v1.RunService/StartRun"
        | "/wormation.v1.RunService/RetryRun"
        | "/wormation.v1.RunService/ContinueRun"
        | "/wormation.v1.RunService/CancelRun" => scoped(Scope::RunsExecute),
        "/wormation.v1.RunService/GetAgentPreview"
        | "/wormation.v1.RunService/DecideAgentTool"
        | "/wormation.v1.FlowService/PrepareTriggerSample"
        | "/wormation.v1.FlowService/GetTriggerSample"
        | "/wormation.v1.FlowService/CancelTriggerSample" => {
            scoped(Scope::FlowsWrite) && scoped(Scope::RunsExecute)
        }
        "/wormation.v1.RunService/CleanUpExecutions" => {
            scoped(Scope::Admin) && scoped(Scope::RunsRead)
        }
        "/wormation.v1.RunService/DeleteRun" | "/wormation.v1.RunService/DeleteRuns" => {
            scoped(Scope::Admin)
        }
        "/wormation.v1.PluginService/GetServerInfo" => session || scoped(Scope::FlowsRead),
        "/wormation.v1.PluginService/ListProtectedBindings"
        | "/wormation.v1.PluginService/ApproveProtectedBinding"
        | "/wormation.v1.PluginService/RetireProtectedBinding" => {
            session && scoped(Scope::Admin) && scoped(Scope::CredentialsRead)
        }
        "/wormation.v1.PluginService/ListDevPlugins"
        | "/wormation.v1.PluginService/LinkDevPlugin"
        | "/wormation.v1.PluginService/BrowseDevPluginDirectories"
        | "/wormation.v1.PluginService/UnlinkDevPlugin"
        | "/wormation.v1.PluginService/ReloadDevPlugin"
        | "/wormation.v1.PluginService/PreviewDevPlugin"
        | "/wormation.v1.PluginService/ReviewDevPlugin"
        | "/wormation.v1.PluginService/SearchPlugins"
        | "/wormation.v1.PluginService/BrowseGithub"
        | "/wormation.v1.PluginService/SetGithubReleases"
        | "/wormation.v1.PluginService/SetGithubSearch"
        | "/wormation.v1.PluginService/SaveMarketplaceInstance"
        | "/wormation.v1.PluginService/RemoveMarketplaceInstance"
        | "/wormation.v1.PluginService/ListCuratedPlugins"
        | "/wormation.v1.PluginService/GetCuratedImage"
        | "/wormation.v1.PluginService/ListPluginSources"
        | "/wormation.v1.PluginService/SavePluginSource"
        | "/wormation.v1.PluginService/RemovePluginSource"
        | "/wormation.v1.PluginService/FetchPlugin"
        | "/wormation.v1.PluginService/GetPluginFetch"
        | "/wormation.v1.PluginService/LinkPluginSource"
        | "/wormation.v1.PluginService/InstallPlugin" => session && scoped(Scope::Admin),
        "/wormation.v1.PluginService/ListPluginCredentials"
        | "/wormation.v1.PluginService/ReviewPluginCredentials"
        | "/wormation.v1.PluginService/ListPluginRemovalCredentials" => {
            scoped(Scope::Admin) && scoped(Scope::CredentialsRead)
        }
        "/wormation.v1.PluginService/ListPlugins"
        | "/wormation.v1.PluginService/InspectPluginRemoval"
        | "/wormation.v1.PluginService/UploadPlugin"
        | "/wormation.v1.PluginService/SetPluginActivation"
        | "/wormation.v1.PluginService/DeletePlugin" => scoped(Scope::Admin),
        "/wormation.v1.CredentialService/GetAiOverview"
        | "/wormation.v1.CredentialService/ListUsedModels"
        | "/wormation.v1.CredentialService/ListAiModelReferences"
        | "/wormation.v1.CredentialService/GetAiUsageDetails" => {
            scoped(Scope::FlowsRead) && scoped(Scope::FlowsWrite) && scoped(Scope::CredentialsRead)
        }
        "/wormation.v1.VersionService/ExportAgentDraft" => {
            scoped(Scope::Admin)
                && scoped(Scope::FlowsRead)
                && scoped(Scope::FlowsWrite)
                && scoped(Scope::CredentialsRead)
        }
        "/wormation.v1.CredentialService/GetAiUsage" => scoped(Scope::FlowsWrite),
        "/wormation.v1.CredentialService/AgentLibrary"
        | "/wormation.v1.CredentialService/ListAgentSkills"
        | "/wormation.v1.CredentialService/PreviewAgentSkillUpload"
        | "/wormation.v1.CredentialService/GetAgentSkillHistory"
        | "/wormation.v1.CredentialService/ListAgentSkillFolders"
        | "/wormation.v1.CredentialService/GetAgentSkillUsage" => scoped(Scope::FlowsRead),
        "/wormation.v1.CredentialService/SaveAgentSkill"
        | "/wormation.v1.CredentialService/PublishAgentSkill"
        | "/wormation.v1.CredentialService/MoveAgentSkill"
        | "/wormation.v1.CredentialService/SaveAgentSkillFolder"
        | "/wormation.v1.CredentialService/DeleteAgentSkillFolder"
        | "/wormation.v1.CredentialService/ArchiveAgentSkill"
        | "/wormation.v1.CredentialService/RestoreAgentSkill" => {
            scoped(Scope::FlowsRead) && scoped(Scope::FlowsWrite)
        }
        "/wormation.v1.CredentialService/TryMcpTool" => {
            scoped(Scope::CredentialsRead)
                && scoped(Scope::FlowsWrite)
                && scoped(Scope::RunsExecute)
        }
        "/wormation.v1.CredentialService/CheckMcpBindings" => {
            scoped(Scope::CredentialsRead) && scoped(Scope::FlowsWrite) && scoped(Scope::FlowsRead)
        }
        "/wormation.v1.CredentialService/DiscoverMcpTools"
        | "/wormation.v1.CredentialService/GetMcpPolicy" => {
            scoped(Scope::CredentialsRead) && scoped(Scope::FlowsWrite)
        }
        "/wormation.v1.CredentialService/ListCredentials"
        | "/wormation.v1.CredentialService/ListCredentialFlows"
        | "/wormation.v1.CredentialService/ListCredentialTypes" => scoped(Scope::CredentialsRead),
        _ => false,
    }
}

pub fn installation_admin(principal: &Principal) -> bool {
    principal.session_user().is_some() && principal.super_admin
}

pub fn bearer_token(headers: &axum::http::HeaderMap) -> Option<&str> {
    let header = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, value) = header.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| value.trim())
        .filter(|value| !value.is_empty())
}

pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

pub fn session_token(headers: &HeaderMap) -> Option<&str> {
    bearer_token(headers).or_else(|| cookie(headers, SESSION_COOKIE))
}

pub fn cookie_value(name: &str, value: &str, seconds: u64, http_only: bool) -> HeaderValue {
    let http_only = if http_only { "; HttpOnly" } else { "" };
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; Max-Age={seconds}; Secure; SameSite=Lax{http_only}"
    ))
    .expect("generated cookies use safe characters")
}

pub fn browser_cookies(session: &wormation_auth::LoginSession) -> [HeaderValue; 2] {
    let ttl = wormation_auth::SESSION_TTL.as_secs();
    [
        cookie_value(SESSION_COOKIE, &session.token, ttl, true),
        cookie_value(
            CSRF_COOKIE,
            session.csrf.as_deref().expect("browser session"),
            ttl,
            false,
        ),
    ]
}

fn unselected_allowed(path: &str) -> bool {
    matches!(
        path,
        "/wormation.v1.AuthService/GetCurrentUser"
            | "/wormation.v1.AuthService/Logout"
            | "/wormation.v1.TeamService/ListTenants"
            | "/wormation.v1.TeamService/SwitchTenant"
            | "/wormation.v1.TeamService/GetTenantLogo"
            | "/wormation.v1.TeamService/AcceptInvitation"
    )
}

// The CLI shares the bearer API. Its self-identification is only an audit hint.
pub fn rpc_channel(headers: &HeaderMap, browser: bool) -> AccessChannel {
    if browser {
        AccessChannel::AdminUi
    } else if headers
        .get("x-wormation-client")
        .is_some_and(|v| v == "wormationctl")
    {
        AccessChannel::Cli
    } else {
        AccessChannel::Api
    }
}

fn local_setup_request(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        && origin == url.origin().ascii_serialization()
        && headers
            .get("host")
            .is_some_and(|host| host == &url[url::Position::BeforeHost..url::Position::AfterPort])
        && headers
            .get("sec-fetch-site")
            .is_none_or(|site| site == "same-origin")
}

pub const PASSKEY_METHODS: [&str; 7] = [
    "/wormation.v1.AuthService/BeginPasskeyLogin",
    "/wormation.v1.AuthService/FinishPasskeyLogin",
    "/wormation.v1.AuthService/BeginPasskeyRegistration",
    "/wormation.v1.AuthService/FinishPasskeyRegistration",
    "/wormation.v1.AuthService/ListPasskeys",
    "/wormation.v1.AuthService/RenamePasskey",
    "/wormation.v1.AuthService/RemovePasskey",
];

pub async fn require_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if !PASSKEY_METHODS.contains(&path) {
        return authorize(state, req, next).await;
    }
    let mut response = match check_passkey_request(&state, &req) {
        Err(status) => status.into_http(),
        Ok(true) => AccessChannel::AdminUi.scope(next.run(req)).await,
        Ok(false) => authorize(state, req, next).await,
    };
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    response
}

// Only the two explicitly named login RPCs can bypass session authentication.
fn check_passkey_request(state: &AppState, req: &Request) -> Result<bool, Status> {
    let path = req.uri().path();
    let headers = req.headers();
    let denied = || Status::permission_denied("a same-origin browser request is required");
    if headers.contains_key(AUTHORIZATION)
        || headers
            .get("sec-fetch-site")
            .is_some_and(|s| s != "same-origin")
    {
        return Err(denied());
    }
    let login = matches!(
        path,
        "/wormation.v1.AuthService/BeginPasskeyLogin"
            | "/wormation.v1.AuthService/FinishPasskeyLogin"
    );
    if login || path.ends_with("PasskeyRegistration") {
        let rp = state
            .passkeys
            .as_ref()
            .ok_or_else(|| Status::failed_precondition("passkeys unavailable"))?;
        if headers.get("origin").and_then(|o| o.to_str().ok()) != Some(rp.origin()) {
            return Err(denied());
        }
    } else if !headers
        .get("sec-fetch-site")
        .is_some_and(|s| s == "same-origin")
        && !state.public_url.as_ref().is_some_and(|url| {
            headers
                .get("origin")
                .is_some_and(|o| o == url.origin().ascii_serialization().as_str())
        })
    {
        return Err(denied());
    }
    if login {
        let peer = req
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .ok_or_else(denied)?;
        let ip = wormation_triggers::address::client(
            peer.0.ip(),
            headers
                .get_all("x-forwarded-for")
                .iter()
                .map(HeaderValue::as_bytes),
            &state.trusted_proxies,
        )
        .ok_or_else(denied)?;
        if !state.login_limiter.check(&format!("passkey:{path}:{ip}")) {
            return Err(Status::resource_exhausted(
                "Too many attempts. Try again later.",
            ));
        }
    }
    Ok(login)
}

async fn authorize(state: AppState, mut req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if matches!(
        path,
        "/wormation.v1.AuthService/GetSetupStatus" | "/wormation.v1.AuthService/CreateFirstAdmin"
    ) {
        if !local_setup_request(req.headers()) {
            return Status::permission_denied("setup requires a local same-origin request")
                .into_http();
        }
        let mut response = next.run(req).await;
        response
            .headers_mut()
            .insert("cache-control", HeaderValue::from_static("no-store"));
        return response;
    }
    if matches!(
        path,
        "/wormation.v1.AuthService/Login" | "/wormation.v1.TeamService/RedeemInvitation"
    ) {
        if req
            .headers()
            .get("sec-fetch-site")
            .is_some_and(|site| site != "same-origin" && site != "none")
        {
            return Status::permission_denied("sign-in requires a same-origin request").into_http();
        }
        // Login selects its channel from the decoded session mode.
        let browser = path == "/wormation.v1.TeamService/RedeemInvitation"
            && req.headers().contains_key("sec-fetch-site");
        let channel = rpc_channel(req.headers(), browser);
        return channel.scope(next.run(req)).await;
    }
    if path == "/wormation.v1.SystemService/GetAppearanceDefaults"
        || path.starts_with("/grpc.health.v1.Health/")
    {
        return next.run(req).await;
    }
    let bearer = bearer_token(req.headers());
    if bearer.is_some()
        && matches!(
            path,
            "/wormation.v1.AuthService/ListMcpConnections"
                | "/wormation.v1.AuthService/RestrictMcpConnection"
        )
    {
        return Status::permission_denied("manage MCP connections in a browser session")
            .into_http();
    }
    let channel = rpc_channel(req.headers(), bearer.is_none());
    let identity = if let Some(token) = bearer {
        wormation_auth::authenticate(&state.pool, token)
            .await
            .map(|p| p.map(AuthIdentity::Active))
    } else if let Some(token) = cookie(req.headers(), SESSION_COOKIE) {
        let Some(csrf) = req
            .headers()
            .get(CSRF_HEADER)
            .and_then(|header| header.to_str().ok())
        else {
            return Status::permission_denied("CSRF token required").into_http::<Body>();
        };
        wormation_auth::authenticate_cookie(&state.pool, token, csrf).await
    } else {
        if path == "/wormation.v1.SystemService/SetInstanceLogo" {
            return Status::permission_denied("installation administrator required").into_http();
        }
        return Status::unauthenticated("login required").into_http::<Body>();
    };
    match identity {
        Ok(Some(AuthIdentity::Unselected(session))) => {
            if !unselected_allowed(path) {
                let mut status = Status::failed_precondition("select an active tenant to continue");
                status.metadata_mut().insert(
                    "x-wormation-tenant-selection-required",
                    "1".parse().unwrap(),
                );
                return status.into_http();
            }
            req.extensions_mut().insert(session);
            channel.scope(next.run(req)).await
        }
        Ok(Some(AuthIdentity::Active(principal))) => {
            if !permitted(path, &principal) {
                if matches!(
                    path,
                    "/wormation.v1.SystemService/SetWorkerPause"
                        | "/wormation.v1.SystemService/SetInstallationPause"
                        | "/wormation.v1.SystemService/ActivatePluginProtocol"
                ) {
                    tracing::warn!(actor=?principal.user_id,rpc=path,result="permission_denied","workflow dispatch control");
                }
                return Status::permission_denied("permission does not allow this operation")
                    .into_http();
            }
            req.extensions_mut().insert(principal);
            channel.scope(next.run(req)).await
        }
        Ok(None) => Status::unauthenticated("invalid or expired session").into_http(),
        Err(err) => {
            tracing::error!(%err, "authentication failed");
            Status::internal("authentication failed").into_http()
        }
    }
}

pub fn require_scope<T>(request: &tonic::Request<T>, scope: Scope) -> Result<&Principal, Status> {
    let principal = principal(request)?;
    if !principal.allows(scope) {
        return Err(Status::permission_denied(format!(
            "required scope: {}",
            scope.as_str()
        )));
    }
    Ok(principal)
}

pub fn session_user<T>(request: &tonic::Request<T>) -> Result<Uuid, Status> {
    if let Some(session) = request.extensions().get::<UnselectedSession>() {
        return Ok(session.user_id);
    }
    principal(request)?
        .session_user()
        .ok_or_else(|| Status::permission_denied("sign in as a user to perform this operation"))
}

/// The authenticated caller; set by [`require_auth`].
pub fn principal<T>(request: &tonic::Request<T>) -> Result<&Principal, Status> {
    request
        .extensions()
        .get::<Principal>()
        .ok_or_else(|| Status::unauthenticated("login required"))
}

/// Tenant of the authenticated caller.
pub fn tenant<T>(request: &tonic::Request<T>) -> Result<Uuid, Status> {
    principal(request).map(|p| p.tenant_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wormation_auth::{ApiToken, Role};

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn passkey_origin_browser_and_address_checks(pool: wormation_db::PgPool) {
        let mut state = crate::webhooks::tests::state(&pool);
        let request = |method: &str| {
            axum::http::Request::builder()
                .uri(format!("/wormation.v1.AuthService/{method}"))
                .header("origin", "https://login.example.test")
                .header("sec-fetch-site", "same-origin")
                .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                    [127, 0, 0, 1],
                    8080,
                ))))
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let mut login = request("BeginPasskeyLogin");
        assert!(check_passkey_request(&state, &login).is_err());
        assert!(!check_passkey_request(&state, &request("RemovePasskey")).unwrap());
        state.public_url = Some(url::Url::parse("https://login.example.test").unwrap());
        state.passkeys = Some(std::sync::Arc::new(
            wormation_auth::passkeys::RelyingParty::new(state.public_url.as_ref()).unwrap(),
        ));
        let mut registration = request("BeginPasskeyRegistration");
        assert!(!check_passkey_request(&state, &registration).unwrap());
        registration
            .headers_mut()
            .insert(AUTHORIZATION, HeaderValue::from_static("Bearer example"));
        assert!(check_passkey_request(&state, &registration).is_err());
        let mut finish = request("FinishPasskeyLogin");
        finish.headers_mut().insert(
            "origin",
            HeaderValue::from_static("https://login.example.test:8443"),
        );
        assert!(check_passkey_request(&state, &finish).is_err());
        assert!(check_passkey_request(&state, &login).unwrap());
        // The fixture permits one attempt per key. A spoofed address cannot reset it.
        login
            .headers_mut()
            .insert("x-forwarded-for", HeaderValue::from_static("192.0.2.1"));
        assert_eq!(
            check_passkey_request(&state, &login).unwrap_err().code(),
            tonic::Code::ResourceExhausted
        );
        assert!(check_passkey_request(&state, &request("FinishPasskeyLogin")).unwrap());
    }

    #[test]
    fn agent_workspace_roles_and_delegated_scopes() {
        let mut caller = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "editor@example.test".into(),
            display_name: "Editor".into(),
            api_token: None,
            role: Role::Viewer,
            super_admin: false,
        };
        for role in [Role::Viewer, Role::Operator, Role::Editor, Role::Admin] {
            caller.role = role;
            for operation in [
                "ListAgentSkills",
                "PreviewAgentSkillUpload",
                "GetAgentSkillHistory",
                "ListAgentSkillFolders",
                "GetAgentSkillUsage",
            ] {
                assert!(permitted(
                    &format!("/wormation.v1.CredentialService/{operation}"),
                    &caller
                ));
            }
            for operation in [
                "SaveAgentSkill",
                "PublishAgentSkill",
                "MoveAgentSkill",
                "SaveAgentSkillFolder",
                "DeleteAgentSkillFolder",
                "ArchiveAgentSkill",
                "RestoreAgentSkill",
                "GetAiUsage",
                "TryMcpTool",
                "CheckMcpBindings",
                "DiscoverMcpTools",
                "GetMcpPolicy",
            ] {
                assert_eq!(
                    permitted(
                        &format!("/wormation.v1.CredentialService/{operation}"),
                        &caller
                    ),
                    role >= Role::Editor,
                    "{operation}"
                );
            }
            assert_eq!(
                permitted("/wormation.v1.VersionService/ExportAgentDraft", &caller),
                role >= Role::Admin
            );
            for path in [
                "/wormation.v1.RunService/GetAgentPreview",
                "/wormation.v1.RunService/DecideAgentTool",
            ] {
                assert_eq!(permitted(path, &caller), role >= Role::Editor);
            }
            for operation in ["SetAiBudget", "SetMcpPolicy"] {
                assert_eq!(
                    permitted(
                        &format!("/wormation.v1.CredentialService/{operation}"),
                        &caller
                    ),
                    role == Role::Admin
                );
            }
        }
        caller.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [
                Scope::Admin,
                Scope::FlowsRead,
                Scope::FlowsWrite,
                Scope::CredentialsRead,
            ]
            .into_iter()
            .collect(),
        });
        assert!(permitted(
            "/wormation.v1.CredentialService/DiscoverMcpTools",
            &caller
        ));
        for path in [
            "/wormation.v1.CredentialService/TryMcpTool",
            "/wormation.v1.CredentialService/SetAiBudget",
            "/wormation.v1.CredentialService/SetMcpPolicy",
            "/wormation.v1.RunService/DecideAgentTool",
        ] {
            assert!(!permitted(path, &caller));
        }
    }

    #[test]
    fn first_admin_requires_matching_loopback_origin() {
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("localhost:5173"));
        assert!(!local_setup_request(&headers));
        headers.insert("origin", HeaderValue::from_static("http://localhost:5173"));
        assert!(local_setup_request(&headers));
        headers.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(!local_setup_request(&headers));
        headers.remove("sec-fetch-site");
        headers.insert("host", HeaderValue::from_static("localhost:8080"));
        assert!(!local_setup_request(&headers));
        headers.insert("host", HeaderValue::from_static("example.test"));
        headers.insert("origin", HeaderValue::from_static("https://example.test"));
        assert!(!local_setup_request(&headers));
    }

    #[test]
    fn ai_reports_require_all_three_scopes() {
        let mut caller = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "editor@example.test".into(),
            display_name: "Editor".into(),
            api_token: None,
            role: Role::Editor,
            super_admin: false,
        };
        let scopes = [Scope::FlowsRead, Scope::FlowsWrite, Scope::CredentialsRead];
        for missing in scopes.into_iter().map(Some).chain([None]) {
            caller.api_token = Some(ApiToken {
                id: Uuid::new_v4(),
                scopes: scopes.into_iter().filter(|s| Some(*s) != missing).collect(),
            });
            for name in [
                "GetAiOverview",
                "ListUsedModels",
                "ListAiModelReferences",
                "GetAiUsageDetails",
            ] {
                let path = format!("/wormation.v1.CredentialService/{name}");
                assert_eq!(permitted(&path, &caller), missing.is_none(), "{name}");
            }
        }
    }

    #[test]
    fn saved_upgrades_require_review_and_authoring_scopes() {
        let list = "/wormation.v1.FlowService/ListPluginUpgradeFlows";
        let apply = "/wormation.v1.FlowService/ApplyPluginUpgrade";
        let mut caller = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "editor@example.test".into(),
            display_name: "Editor".into(),
            api_token: None,
            role: Role::Editor,
            super_admin: false,
        };
        let scopes = [Scope::FlowsRead, Scope::FlowsWrite, Scope::CredentialsRead];
        for missing in scopes.into_iter().map(Some).chain([None]) {
            caller.api_token = Some(ApiToken {
                id: Uuid::new_v4(),
                scopes: scopes.into_iter().filter(|s| Some(*s) != missing).collect(),
            });
            assert_eq!(permitted(list, &caller), missing != Some(Scope::FlowsRead));
            assert_eq!(permitted(apply, &caller), missing.is_none());
            assert_eq!(
                permitted("/wormation.v1.FlowService/ReviewBuiltInUpgrade", &caller),
                missing != Some(Scope::FlowsRead)
            );
            assert_eq!(
                permitted("/wormation.v1.FlowService/ApplyBuiltInUpgrade", &caller),
                missing.is_none()
            );
        }
        caller.role = Role::Viewer;
        assert!(!permitted(apply, &caller));
        assert!(!permitted(
            "/wormation.v1.FlowService/ApplyBuiltInUpgrade",
            &caller
        ));
    }

    #[test]
    fn retirement_requires_run_access_and_package_member_access() {
        let path = "/wormation.v1.FlowService/ListNativeReferences";
        let scopes = [Scope::FlowsRead, Scope::FlowsWrite, Scope::RunsRead];
        for missing in scopes.into_iter().map(Some).chain([None]) {
            let principal = Principal {
                user_id: Some(Uuid::new_v4()),
                tenant_id: Uuid::new_v4(),
                email: "editor@example.test".into(),
                display_name: "Editor".into(),
                api_token: Some(ApiToken {
                    id: Uuid::new_v4(),
                    scopes: scopes.into_iter().filter(|s| Some(*s) != missing).collect(),
                }),
                role: Role::Editor,
                super_admin: false,
            };
            assert_eq!(permitted(path, &principal), missing.is_none());
        }
    }

    #[test]
    fn removal_details_require_both_permissions() {
        let path = "/wormation.v1.PluginService/ListPluginRemovalCredentials";
        let mut principal = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "admin@example.test".into(),
            display_name: "Admin".into(),
            api_token: None,
            role: Role::Admin,
            super_admin: false,
        };
        assert!(permitted(path, &principal));
        for scope in [Scope::Admin, Scope::CredentialsRead] {
            principal.api_token = Some(ApiToken {
                id: Uuid::new_v4(),
                scopes: [scope].into(),
            });
            assert!(!permitted(path, &principal));
        }
    }

    #[test]
    fn workflow_variable_grants_are_tenant_and_role_scoped() {
        let read = "/wormation.v1.VersionService/GetWorkflowVariable";
        let write = "/wormation.v1.VersionService/SetWorkflowVariable";
        let mut caller = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "reader@example.test".into(),
            display_name: "Reader".into(),
            api_token: None,
            role: Role::Viewer,
            super_admin: false,
        };
        assert!(permitted(read, &caller));
        assert!(!permitted(write, &caller));
        caller.role = Role::Admin;
        caller.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::FlowsWrite].into(),
        });
        assert!(!permitted(read, &caller));
        assert!(permitted(write, &caller));
        assert!(
            wormation_app::workflow_variables::owner(
                caller.tenant_id,
                None,
                true,
                caller.allows(Scope::Admin)
            )
            .is_err()
        );
    }

    #[test]
    fn client_hint_only_identifies_the_cli_on_non_browser_requests() {
        let mut headers = HeaderMap::new();
        assert_eq!(rpc_channel(&headers, false), AccessChannel::Api);
        headers.insert("x-wormation-client", HeaderValue::from_static("mcp"));
        assert_eq!(rpc_channel(&headers, false), AccessChannel::Api);
        headers.insert(
            "x-wormation-client",
            HeaderValue::from_static("wormationctl"),
        );
        assert_eq!(rpc_channel(&headers, false), AccessChannel::Cli);
        assert_eq!(rpc_channel(&headers, true), AccessChannel::AdminUi);
    }

    #[test]
    fn resource_icon_read_and_write_scopes_are_independent() {
        let flows = "/wormation.v1.FlowService/ListFlowIconChoices";
        let tables = "/wormation.v1.TableService/ListTableIconChoices";
        let update = "/wormation.v1.FlowService/UpdateFlowIcon";
        let mut principal = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "reader@example.test".into(),
            display_name: "Reader".into(),
            api_token: None,
            role: Role::Viewer,
            super_admin: false,
        };
        assert!(permitted(flows, &principal));
        assert!(permitted(tables, &principal));
        assert!(!permitted(update, &principal));
        principal.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::FlowsWrite].into(),
        });
        assert!(!permitted(update, &principal));
        principal.role = Role::Editor;
        assert!(!permitted(flows, &principal));
        assert!(!permitted(tables, &principal));
        assert!(permitted(update, &principal));
    }

    #[test]
    fn clearing_node_state_requires_flow_write() {
        let paths = [
            "/wormation.v1.FlowService/CountNodeDedupData",
            "/wormation.v1.FlowService/ClearNodeDedupData",
            "/wormation.v1.FlowService/ClearNodeCache",
        ];
        let mut principal = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "viewer@example.test".into(),
            display_name: "Viewer".into(),
            api_token: None,
            role: Role::Viewer,
            super_admin: false,
        };
        assert!(paths.iter().all(|path| !permitted(path, &principal)));
        principal.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::FlowsWrite].into(),
        });
        assert!(paths.iter().all(|path| !permitted(path, &principal)));
        principal.role = Role::Editor;
        assert!(paths.iter().all(|path| permitted(path, &principal)));
        principal.api_token.as_mut().unwrap().scopes = [Scope::FlowsRead].into();
        assert!(paths.iter().all(|path| !permitted(path, &principal)));
    }

    #[test]
    fn revision_cleanup_matches_flow_retention_permissions() {
        let preview = "/wormation.v1.VersionService/PreviewRevisionCleanup";
        let cleanup = "/wormation.v1.VersionService/CleanUpRevisions";
        let mut principal = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "reader@example.test".into(),
            display_name: "Reader".into(),
            api_token: None,
            role: Role::Viewer,
            super_admin: false,
        };
        assert!(permitted(preview, &principal));
        assert!(!permitted(cleanup, &principal));
        principal.role = Role::Editor;
        assert!(permitted(cleanup, &principal));
        principal.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::FlowsRead].into(),
        });
        assert!(permitted(preview, &principal));
        assert!(!permitted(cleanup, &principal));
    }

    #[test]
    fn environment_permissions_intersect_role_and_delegated_scopes() {
        use wormation_db::environments::Access;
        let mut caller = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: String::new(),
            display_name: String::new(),
            api_token: None,
            role: Role::Editor,
            super_admin: true,
        };
        let allowed = |caller: &Principal, method: &str| {
            permitted(&format!("/wormation.v1.VersionService/{method}"), caller)
        };
        assert!(allowed(&caller, "SetVariable"));
        for method in [
            "CreateEnvironment",
            "SetEnvironmentProtection",
            "ExportBundle",
            "ImportBundle",
        ] {
            assert!(!allowed(&caller, method));
        }
        for (role, scopes, access, bundle) in [
            (
                Role::Editor,
                vec![Scope::FlowsWrite],
                Access::ReadOnly,
                false,
            ),
            (
                Role::Editor,
                vec![Scope::EnvironmentVariablesWrite],
                Access::Editor,
                false,
            ),
            (
                Role::Operator,
                vec![Scope::EnvironmentVariablesWrite],
                Access::ReadOnly,
                false,
            ),
            (
                Role::Owner,
                vec![Scope::EnvironmentVariablesWrite],
                Access::Editor,
                false,
            ),
            (Role::Admin, vec![Scope::Admin], Access::Admin, false),
            (
                Role::Admin,
                vec![Scope::Admin, Scope::FlowsWrite],
                Access::Admin,
                true,
            ),
        ] {
            caller.role = role;
            caller.api_token = Some(ApiToken {
                id: Uuid::new_v4(),
                scopes: scopes.into_iter().collect(),
            });
            assert!(caller.environment_access() == access);
            assert_eq!(allowed(&caller, "SetVariable"), access != Access::ReadOnly);
            for method in ["ExportBundle", "ImportBundle"] {
                assert_eq!(allowed(&caller, method), bundle);
            }
        }
    }

    #[test]
    fn kv_access_requires_explicit_grants_and_role() {
        let mut caller = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "editor@example.test".into(),
            display_name: "Editor".into(),
            api_token: None,
            role: Role::Editor,
            super_admin: false,
        };
        for (scopes, read, write) in [
            (vec![Scope::TablesRead, Scope::TablesWrite], false, false),
            (vec![Scope::KvWrite], false, false),
            (vec![Scope::KvRead], true, false),
            (vec![Scope::KvRead, Scope::KvWrite], true, true),
        ] {
            caller.api_token = Some(ApiToken {
                id: Uuid::new_v4(),
                scopes: scopes.into_iter().collect(),
            });
            for method in ["ListKeys", "GetKey", "SetKey", "DeleteKey"] {
                let expected = if matches!(method, "SetKey" | "DeleteKey") {
                    write
                } else {
                    read
                };
                assert_eq!(
                    permitted(&format!("/wormation.v1.SharedKvService/{method}"), &caller),
                    expected
                );
            }
            let access = caller.internal_table_authority().access;
            assert_eq!(access.permits_kv(false), read);
            assert_eq!(access.permits_kv(true), write);
        }
        caller.role = Role::Viewer;
        assert!(permitted("/wormation.v1.SharedKvService/ListKeys", &caller));
        assert!(!permitted(
            "/wormation.v1.SharedKvService/DeleteKey",
            &caller
        ));
    }

    #[test]
    fn archived_workflow_purge_requires_its_own_scope() {
        let archive = "/wormation.v1.FlowService/ArchiveFlow";
        let purge = "/wormation.v1.FlowService/PurgeArchivedFlows";
        let mut principal = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "editor@example.test".into(),
            display_name: "Editor".into(),
            api_token: None,
            role: Role::Editor,
            super_admin: false,
        };
        assert!(permitted(archive, &principal));
        assert!(!permitted(purge, &principal));
        principal.role = Role::Admin;
        assert!(permitted(purge, &principal));
        principal.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::Admin, Scope::FlowsWrite].into(),
        });
        assert!(permitted(archive, &principal));
        assert!(!permitted(purge, &principal));
        principal.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::FlowsPurge].into(),
        });
        assert!(!permitted(archive, &principal));
        assert!(permitted(purge, &principal));
    }

    #[test]
    fn database_catalog_requires_an_editor_session() {
        let paths = [
            "/wormation.v1.PluginService/LookupPluginChoices",
            "/wormation.v1.CredentialService/BeginDatabaseCatalog",
            "/wormation.v1.CredentialService/BrowseRemoteDirectory",
            "/wormation.v1.CredentialService/GetDatabaseCatalog",
        ];
        let mut principal = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "editor@example.test".into(),
            display_name: "Editor".into(),
            api_token: None,
            role: Role::Operator,
            super_admin: false,
        };
        assert!(paths.iter().all(|path| !permitted(path, &principal)));
        principal.role = Role::Editor;
        assert!(paths.iter().all(|path| permitted(path, &principal)));
        principal.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::CredentialsRead, Scope::FlowsWrite].into(),
        });
        assert!(paths.iter().all(|path| !permitted(path, &principal)));
    }

    #[test]
    fn personal_approvals_require_an_operator_session() {
        let mut actor = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "manager@example.test".into(),
            display_name: "Manager".into(),
            api_token: None,
            role: Role::Viewer,
            super_admin: false,
        };
        for path in [
            "/wormation.v1.RunService/GetApprovalReview",
            "/wormation.v1.RunService/SubmitApprovalDecision",
            "/wormation.v1.RunService/ListApprovals",
            "/wormation.v1.RunService/GetMyApprovalSummary",
            "/wormation.v1.RunService/GetNotificationPreferences",
            "/wormation.v1.RunService/UpdateNotificationPreferences",
            "/wormation.v1.RunService/DecideApproval",
        ] {
            actor.role = Role::Viewer;
            actor.api_token = None;
            assert!(!permitted(path, &actor));
            actor.role = Role::Operator;
            assert!(permitted(path, &actor));
            actor.api_token = Some(ApiToken {
                id: Uuid::new_v4(),
                scopes: [Scope::RunsRead, Scope::RunsExecute].into(),
            });
            assert!(!permitted(path, &actor));
        }
    }

    #[test]
    fn execution_cleanup_requires_admin_and_run_access() {
        let package_review = "/wormation.v1.FlowPackageService/ReviewPackageDependencies";
        let package_cleanup = "/wormation.v1.FlowPackageService/CleanUpPackageExecutions";
        let path = "/wormation.v1.RunService/CleanUpExecutions";
        let mut caller = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: String::new(),
            display_name: String::new(),
            api_token: None,
            role: Role::Editor,
            super_admin: false,
        };
        assert!(permitted(package_review, &caller));
        assert!(!permitted(package_cleanup, &caller));
        assert!(!permitted(path, &caller));
        caller.role = Role::Admin;
        assert!(permitted(package_cleanup, &caller));
        assert!(permitted(path, &caller));
        caller.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::Admin, Scope::RunsRead].into(),
        });
        assert!(!permitted(package_cleanup, &caller));
        assert!(!permitted(package_review, &caller));
        for scope in [Scope::Admin, Scope::RunsRead] {
            caller.api_token = Some(ApiToken {
                id: Uuid::new_v4(),
                scopes: [scope].into(),
            });
            assert!(!permitted(path, &caller));
        }
    }

    #[test]
    fn execution_overview_requires_runs_read() {
        for path in [
            "/wormation.v1.RunService/ListExecutions",
            "/wormation.v1.RunService/PreviewExecutionCleanup",
            "/wormation.v1.RunService/ListPendingApprovalRuns",
            "/wormation.v1.RunService/GetExecutionStatistics",
        ] {
            let mut principal = Principal {
                user_id: Some(Uuid::new_v4()),
                tenant_id: Uuid::new_v4(),
                email: "reader@example.test".into(),
                display_name: "Reader".into(),
                api_token: None,
                role: Role::Viewer,
                super_admin: false,
            };
            assert!(!permitted(path, &principal));
            principal.role = Role::Operator;
            assert!(permitted(path, &principal));
            principal.api_token = Some(ApiToken {
                id: Uuid::new_v4(),
                scopes: [Scope::FlowsRead].into(),
            });
            assert!(!permitted(path, &principal));
            principal.api_token = Some(ApiToken {
                id: Uuid::new_v4(),
                scopes: [Scope::RunsRead].into(),
            });
            assert!(permitted(path, &principal));
        }
    }

    #[test]
    fn installation_operations_require_an_installation_admin_session() {
        let paths = [
            "/wormation.v1.TeamService/CreateTenant",
            "/wormation.v1.TeamService/StartTenantBackup",
            "/wormation.v1.TeamService/PreviewTenantDeletion",
            "/wormation.v1.TeamService/PrepareTenantDeletion",
            "/wormation.v1.TeamService/ConfirmTenantDeletion",
            "/wormation.v1.TeamService/GetRecoveryOperation",
            "/wormation.v1.TeamService/CancelRecoveryOperation",
            "/wormation.v1.TeamService/ListTenantBackups",
            "/wormation.v1.TeamService/DownloadTenantBackup",
            "/wormation.v1.TeamService/UploadTenantBackup",
            "/wormation.v1.TeamService/ValidateTenantBackup",
            "/wormation.v1.TeamService/ConfirmTenantRestore",
            "/wormation.v1.TeamService/ActivateRestoredTenant",
            "/wormation.v1.TeamService/GetAuthentication",
            "/wormation.v1.TeamService/ConfigureAuthentication",
            "/wormation.v1.TeamService/ListInstallationTenants",
            "/wormation.v1.SystemService/GetSystemStatus",
            "/wormation.v1.SystemService/ListPluginNetworkRules",
            "/wormation.v1.SystemService/SavePluginNetworkRule",
            "/wormation.v1.SystemService/DeletePluginNetworkRule",
            "/wormation.v1.SystemService/GetChangelog",
            "/wormation.v1.SystemService/GetUpdateStatus",
            "/wormation.v1.SystemService/CheckForUpdates",
            "/wormation.v1.SystemService/ListDeploymentEnvironment",
            "/wormation.v1.SystemService/ListWorkers",
            "/wormation.v1.SystemService/SetWorkerPause",
            "/wormation.v1.SystemService/SetInstallationPause",
            "/wormation.v1.SystemService/ActivatePluginProtocol",
            "/wormation.v1.SystemService/SetAppearanceDefaults",
            "/wormation.v1.SystemService/CreateCustomColorScheme",
            "/wormation.v1.SystemService/UpdateCustomColorScheme",
            "/wormation.v1.SystemService/DeleteCustomColorScheme",
            "/wormation.v1.SystemService/GenerateCustomColorScheme",
            "/wormation.v1.SystemService/SetInstanceLogo",
        ];
        let mut principal = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "admin@example.test".into(),
            display_name: "Admin".into(),
            api_token: None,
            role: Role::Owner,
            super_admin: false,
        };
        for role in [
            Role::Viewer,
            Role::Operator,
            Role::Editor,
            Role::Owner,
            Role::Admin,
        ] {
            principal.role = role;
            assert!(
                paths.iter().all(|path| !permitted(path, &principal)),
                "tenant {role:?}"
            );
        }
        principal.super_admin = true;
        assert!(
            paths.iter().all(|path| permitted(path, &principal)),
            "installation admin"
        );
        principal.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::Admin].into(),
        });
        assert!(
            paths.iter().all(|path| !permitted(path, &principal)),
            "delegated token"
        );
    }

    #[test]
    fn tenant_profile_and_credential_changes_require_admin_sessions() {
        let paths = [
            "/wormation.v1.PluginService/ListProtectedBindings",
            "/wormation.v1.PluginService/ApproveProtectedBinding",
            "/wormation.v1.PluginService/RetireProtectedBinding",
            "/wormation.v1.PluginService/LinkDevPlugin",
            "/wormation.v1.PluginService/BrowseDevPluginDirectories",
            "/wormation.v1.PluginService/ReloadDevPlugin",
            "/wormation.v1.PluginService/UnlinkDevPlugin",
            "/wormation.v1.PluginService/ListDevPlugins",
            "/wormation.v1.PluginService/PreviewDevPlugin",
            "/wormation.v1.PluginService/ReviewDevPlugin",
            "/wormation.v1.PluginService/SearchPlugins",
            "/wormation.v1.PluginService/BrowseGithub",
            "/wormation.v1.PluginService/SetGithubReleases",
            "/wormation.v1.PluginService/SetGithubSearch",
            "/wormation.v1.PluginService/SaveMarketplaceInstance",
            "/wormation.v1.PluginService/RemoveMarketplaceInstance",
            "/wormation.v1.PluginService/ListCuratedPlugins",
            "/wormation.v1.PluginService/GetCuratedImage",
            "/wormation.v1.PluginService/ListPluginSources",
            "/wormation.v1.PluginService/SavePluginSource",
            "/wormation.v1.PluginService/RemovePluginSource",
            "/wormation.v1.PluginService/FetchPlugin",
            "/wormation.v1.PluginService/GetPluginFetch",
            "/wormation.v1.PluginService/InstallPlugin",
            "/wormation.v1.PluginService/LinkPluginSource",
            "/wormation.v1.TeamService/UpdateTenantProfile",
            "/wormation.v1.TeamService/SetTenantLogo",
            "/wormation.v1.TeamService/ListTenantIconChoices",
            "/wormation.v1.CredentialService/UpdateCredential",
            "/wormation.v1.CredentialService/TestDraftCredential",
            "/wormation.v1.CredentialService/ListOAuthApps",
            "/wormation.v1.CredentialService/CreateOAuthApp",
            "/wormation.v1.CredentialService/UpdateOAuthApp",
            "/wormation.v1.CredentialService/DeleteOAuthApp",
        ];
        let mut principal = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: "admin@example.test".into(),
            display_name: "Admin".into(),
            api_token: None,
            role: Role::Editor,
            super_admin: false,
        };
        assert!(paths.iter().all(|path| !unselected_allowed(path)));
        for role in [Role::Viewer, Role::Operator, Role::Editor] {
            principal.role = role;
            assert!(paths.iter().all(|path| !permitted(path, &principal)));
        }
        for role in [Role::Owner, Role::Admin] {
            principal.role = role;
            assert!(paths.iter().all(|path| permitted(path, &principal)));
        }
        principal.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::Admin].into(),
        });
        assert!(paths.iter().all(|path| !permitted(path, &principal)));
    }
}
