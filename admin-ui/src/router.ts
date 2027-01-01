import { createRouter, createWebHistory, isNavigationFailure, NavigationFailureType } from 'vue-router'

import { csrfToken, onSessionExpired, onTenantSelectionRequired, safeDestination } from './api/session'
import { guideDestination, guideIsPublic, type GuideTopicId } from './help/topics'
import { adminSettingsPath, adminSettingsSections, visibleAdminSettings } from './lib/navigation'
import { setPageTitle } from './lib/pageTitle'
import { useAuthStore } from './stores/auth'

declare module 'vue-router' {
  interface RouteMeta {
    title?: string
    public?: boolean
    requiresAuthOnly?: boolean
    editor?: boolean
    operator?: boolean
    settingsAccess?: (typeof adminSettingsSections)[number]['access']
    help?: GuideTopicId
  }
}

export const router = createRouter({
  history: createWebHistory(),
  routes: [
    { path: '/licenses', name: 'open-source-licenses', component: () => import('./views/LicensesView.vue'), meta: { title: 'Open-source licenses', public: true, help: 'open-source-licenses' } },
    { path: '/', redirect: '/flows' },
    { path: '/select-tenant', name: 'select-tenant', component: () => import('./views/TenantSelectionView.vue'), meta: { title: 'Select tenant', requiresAuthOnly: true, help: 'select-tenant' } },
    { path: '/login', name: 'login', component: () => import('./views/LoginView.vue'), meta: { title: 'Sign in', public: true, help: 'login' } },
    { path: '/invite', name: 'invite', component: () => import('./views/InvitationView.vue'), meta: { title: 'Invitation', public: true, help: 'invite' } },
    { path: '/help/published-fleet', redirect: { name: 'guide', params: { topic: ['flows', 'health'] } } },
    { path: '/help/admin-settings/environment-variables', redirect: '/help/variables' },
    { path: '/help/:topic(.*)*', name: 'guide', component: () => import('./help/GuideLanding.vue'), meta: { title: 'User Guide' } },
    {
      path: '/flows',
      children: [
        { path: '', name: 'flows', component: () => import('./views/FlowList.vue'), meta: { title: 'Flows', help: 'flows' } },
        { path: 'archive', name: 'flow-archive', component: () => import('./views/FlowArchiveView.vue'), meta: { title: 'Flow archive', help: 'flow-archive' } },
        { path: 'overview', name: 'flow-overview', redirect: { name: 'flow-health' } },
        { path: 'health', name: 'flow-health', component: () => import('./views/FlowHealthView.vue'), meta: { title: 'Flow health', operator: true, help: 'flow-health' } },
        { path: 'webhooks', name: 'flow-webhooks', component: () => import('./views/FlowWebhooksView.vue'), meta: { title: 'Webhooks', help: 'flow-webhooks' } },
        { path: 'schedules', name: 'flow-schedules', component: () => import('./views/FlowSchedulesView.vue'), meta: { title: 'Schedules', help: 'flow-schedules' } },
        { path: 'updates', name: 'flow-updates', component: () => import('./views/FlowUpdatesView.vue'), meta: { title: 'Node updates', help: 'flow-updates' } },
        { path: 'data-flow-map', name: 'data-flow-map', component: () => import('./views/DataFlowMapView.vue'), meta: { title: 'Data Flow Map', help: 'data-flow-map' } },
        { path: ':id', name: 'flow', component: () => import('./views/FlowEditor.vue'), props: true, meta: { title: 'Flow editor', help: 'flow' } },
      ],
    },
    { path: '/executions', name: 'executions', component: () => import('./views/ExecutionsView.vue'), meta: { title: 'Executions', operator: true, help: 'executions' } },
    { path: '/executions/statistics', name: 'execution-statistics', component: () => import('./views/ExecutionsView.vue'), meta: { title: 'Execution statistics', operator: true, help: 'executionStatistics' } },
    { path: '/chat/:id?', name: 'workflow-chat', component: () => import('./views/WorkflowChatView.vue'), meta: { title: 'Chat', operator: true, help: 'workflow-chat' } },
    {
      path: '/tables',
      children: [
        { path: '', name: 'tables', component: () => import('./views/TablesView.vue'), meta: { title: 'Tables', help: 'tables' } },
        { path: ':id', name: 'internal-table', component: () => import('./views/InternalTableView.vue'), props: true, meta: { title: 'Table', help: 'internal-table' } },
      ],
    },
    { path: '/kv-store', name: 'kv-store', component: () => import('./views/KvStoreView.vue'), meta: { title: 'KV', help: 'kv-store' } },
    { path: '/dashboards', name: 'dashboards', component: () => import('./views/DashboardsView.vue'), meta: { title: 'Dashboards', help: 'dashboards' } },
    { path: '/dashboards/:id', name: 'dashboard', component: () => import('./views/DashboardView.vue'), props: true, meta: { title: 'Dashboard', help: 'dashboard' } },
    { path: '/library', name: 'library', component: () => import('./views/LibraryView.vue'), meta: { title: 'Library', help: 'library' } },
    { path: '/ai', name: 'ai-overview', component: () => import('./views/AiOverviewView.vue'), meta: { title: 'AI', editor: true, help: 'ai-overview' } },
    { path: '/ai/used-models', name: 'used-models', component: () => import('./views/UsedModelsView.vue'), meta: { title: 'Used Models', editor: true, help: 'used-models' } },
    { path: '/ai/mcp-servers', name: 'mcp-servers', component: () => import('./views/McpServersView.vue'), meta: { title: 'MCP servers', editor: true, help: 'mcp-servers' } },
    { path: '/ai/usage', name: 'ai-usage', component: () => import('./views/AiUsageView.vue'), meta: { title: 'AI usage', editor: true, help: 'ai-usage' } },
    { path: '/ai/skills', name: 'skills', component: () => import('./views/SkillsView.vue'), meta: { title: 'Skills', editor: true, help: 'skills' } },
    { path: '/ai/skills/:id', name: 'skill-editor', component: () => import('./views/SkillView.vue'), props: true, meta: { title: 'Edit skill', editor: true, help: 'skill-editor' } },
    { path: '/library/drafts/:name', name: 'package-draft', component: () => import('./views/PackageDraftView.vue'), props: true, meta: { title: 'Package draft', editor: true, help: 'package-draft' } },
    { path: '/published-fleet', redirect: { name: 'flow-health' } },
    { path: '/approvals', name: 'approvals', component: () => import('./views/ApprovalsView.vue'), meta: { title: 'Approvals', operator: true, help: 'approvals' } },
    { path: '/credentials', name: 'credentials', component: () => import('./views/CredentialsView.vue'), meta: { title: 'Credentials', editor: true, help: 'credentials' } },
    { path: '/variables', name: 'variables', component: () => import('./views/VariablesView.vue'), meta: { title: 'Variables', editor: true, help: 'variables' } },
    { path: '/profile', name: 'profile', component: () => import('./views/ProfileView.vue'), meta: { title: 'My profile', help: 'profile' } },
    { path: '/api-tokens', name: 'api-tokens', component: () => import('./views/ApiTokensView.vue'), meta: { title: 'API tokens', help: 'api-tokens' } },
    { path: '/mcp-connections', name: 'mcp-connections', component: () => import('./views/McpConnectionsView.vue'), meta: { title: 'MCP connections', help: 'mcp-connections' } },
    {
      path: adminSettingsPath,
      name: 'admin-settings',
      component: () => import('./views/AdminSettingsLayout.vue'),
      meta: { title: 'Admin settings', help: 'admin-settings' },
      children: adminSettingsSections.map(({ path, label, access, component }) => ({
        path, name: path, component, meta: { title: label, settingsAccess: access, help: path },
      })),
    },
    { path: '/team', redirect: { name: 'team' } },
    { path: '/plugins', redirect: { name: 'plugins' } },
    { path: '/environments', alias: `${adminSettingsPath}/environment-variables`, name: 'legacy-environments', redirect: { name: 'variables' } },
    { path: '/system', redirect: { name: 'system' } },
    // Review page for node icons, only in dev builds.
    ...(import.meta.env.DEV
      ? [{ path: '/dev/icons', name: 'dev-icons', component: () => import('./views/IconGalleryView.vue'), meta: { title: 'Icon gallery', public: true, help: 'dev-icons' as const } }]
      : []),
  ],
})

function isPublicRoute(to: Pick<typeof router.currentRoute.value, 'name' | 'meta' | 'params' | 'hash'>): boolean {
  if (to.name === 'guide') return guideIsPublic(guideDestination(to.params.topic, to.hash))
  return to.meta.public ?? false
}

// Only public routes and public guide topics can be opened without a session.
router.beforeEach(async (to) => {
  const auth = useAuthStore()
  // Resolve legacy bookmarks only after login and tenant selection establish the role.
  const legacy = to.redirectedFrom?.name === 'legacy-environments' ? to.redirectedFrom : undefined
  const destination = legacy?.fullPath ?? to.fullPath
  if (!await auth.restore() && !isPublicRoute(to)) {
    // Retry once, so a brief outage or a request cancelled by leaving the page shows no error.
    await new Promise((resolve) => { setTimeout(resolve, 1000) })
    if (!await auth.restore()) return false
  }
  if (auth.needsTenantSelection && !to.meta.requiresAuthOnly && to.name !== 'guide'
    && (to.name === 'login' || !isPublicRoute(to))) {
    return { name: 'select-tenant', query: { redirect: safeDestination(to.name === 'login' ? to.query.redirect : destination) } }
  }
  if (isPublicRoute(to)) return auth.loggedIn && to.name === 'login' ? '/flows' : true
  if (!auth.loggedIn) return { name: 'login', query: { redirect: destination } }
  if (legacy && to.name === 'variables' && auth.administrator) {
    return { name: 'environments', query: to.query, hash: to.hash }
  }
  if (to.name === 'admin-settings') {
    const [first] = visibleAdminSettings(auth)
    return first ? { name: first.path, query: to.query, hash: to.hash } : '/flows'
  }
  if (to.meta.settingsAccess && !auth[to.meta.settingsAccess]) return '/flows'
  if (to.meta.editor && !auth.editor) return '/flows'
  // A notification can belong to a different tenant. Preserve the exact link.
  if (to.name === 'approvals' && to.query.request && !auth.operator) {
    return { name: 'select-tenant', query: { redirect: to.fullPath } }
  }
  // Viewers can open the overview but not its health report.
  if (to.meta.operator && !auth.operator) return to.redirectedFrom?.name === 'flow-overview' ? { name: 'flow-webhooks' } : '/flows'
  return true
})

router.afterEach((to, _, failure) => {
  const auth = useAuthStore()
  if (!failure) {
    auth.unverifiedPath = undefined
    setPageTitle(to.meta.title)
  } else if (isNavigationFailure(failure, NavigationFailureType.aborted)
    && !auth.loggedIn && csrfToken() && !isPublicRoute(to)) {
    auth.unverifiedPath = to.fullPath
  }
})

onTenantSelectionRequired(() => {
  const auth = useAuthStore()
  if (!auth.user || auth.needsTenantSelection) return
  auth.user = { ...auth.user, tenantId: '', role: '', tenantSelectionRequired: true }
  auth.tenants = []
  void router.replace({ name: 'select-tenant', query: { redirect: safeDestination(router.currentRoute.value.fullPath) } })
})

onSessionExpired(() => {
  useAuthStore().clear()
  const current = router.currentRoute.value
  if (!isPublicRoute(current)) void router.push({ name: 'login', query: { redirect: current.fullPath } })
})
