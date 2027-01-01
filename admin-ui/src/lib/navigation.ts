import { Activity, Bot, Braces, Building2, ClipboardCheck, GitBranch, History, KeyRound, LayoutDashboard, MessageSquare, Package, Palette, Plug, Server, Settings, ShieldCheck, SlidersHorizontal, Sparkles, Table2, Terminal, Ticket, Users, Vault, Workflow, type LucideIcon } from '@lucide/vue'
import { Network, Scale, ScrollText, UserRound } from '@lucide/vue'
import type { RouteComponent } from 'vue-router'

import type { useAuthStore } from '@/stores/auth'

type NavigationAuth = Pick<ReturnType<typeof useAuthStore>, 'operator' | 'editor' | 'administrator' | 'installationAdmin'>

const primarySections = ['build', 'run', 'data', 'configure'] as const

type NavigationEntry = {
  to: string
  label: string
  icon: LucideIcon
  visible: (auth: NavigationAuth) => boolean
} & ({ group: 'primary', section: typeof primarySections[number] } | { group: 'account' })

export const adminSettingsPath = '/admin/settings'

interface AdminSettingsSection {
  path: string
  label: string
  icon: LucideIcon
  access: 'administrator' | 'installationAdmin'
  component: () => Promise<RouteComponent>
}

export const adminSettingsSections = [
  { path: 'team', label: 'Team', icon: Users, access: 'administrator', component: () => import('@/views/TeamView.vue') },
  { path: 'tenant-profile', label: 'Tenant profile', icon: Building2, access: 'administrator', component: () => import('@/views/TenantProfileView.vue') },
  { path: 'retention', label: 'Retention', icon: History, access: 'administrator', component: () => import('@/components/RetentionPolicy.vue') },
  { path: 'plugins', label: 'Plugins', icon: Plug, access: 'administrator', component: () => import('@/views/PluginsView.vue') },
  { path: 'environment-variables', label: 'Environment variables', icon: Braces, access: 'administrator', component: () => import('@/views/EnvironmentVariablesView.vue') },
  { path: 'git-sync', label: 'Git sync', icon: GitBranch, access: 'administrator', component: () => import('@/views/GitSyncView.vue') },
  { path: 'workflow-endpoints', label: 'MCP workflow endpoints', icon: Workflow, access: 'administrator', component: () => import('@/views/WorkflowEndpointsView.vue') },
  { path: 'flow-assistant', label: 'Flow assistant', icon: Sparkles, access: 'administrator', component: () => import('@/views/FlowAssistantSettingsView.vue') },
  { path: 'oauth-apps', label: 'OAuth apps', icon: KeyRound, access: 'administrator', component: () => import('@/views/OAuthAppsView.vue') },
  { path: 'secret-managers', label: 'Secret managers', icon: Vault, access: 'administrator', component: () => import('@/views/SecretManagersView.vue') },
  { path: 'authentication', label: 'Authentication', icon: ShieldCheck, access: 'installationAdmin', component: () => import('@/views/AuthenticationView.vue') },
  { path: 'system', label: 'System overview', icon: Activity, access: 'installationAdmin', component: () => import('@/views/SystemView.vue') },
  { path: 'changelog', label: 'Changelog', icon: ScrollText, access: 'installationAdmin', component: () => import('@/views/ChangelogView.vue') },
  { path: 'workers', label: 'Workers', icon: Server, access: 'installationAdmin', component: () => import('@/views/WorkersView.vue') },
  { path: 'tenants', label: 'Tenants', icon: Building2, access: 'installationAdmin', component: () => import('@/views/TenantsView.vue') },
  { path: 'network-access', label: 'Network access', icon: Network, access: 'installationAdmin', component: () => import('@/views/NetworkAccessView.vue') },
  { path: 'deployment-environment', label: 'Deployment environment', icon: Terminal, access: 'installationAdmin', component: () => import('@/views/DeploymentEnvironmentView.vue') },
  { path: 'appearance', label: 'Platform appearance', icon: Palette, access: 'installationAdmin', component: () => import('@/views/PlatformAppearanceView.vue') },
] as const satisfies readonly AdminSettingsSection[]

export function visibleAdminSettings(auth: NavigationAuth) {
  return adminSettingsSections.filter(({ access }) => auth[access])
}

export const navigation: readonly NavigationEntry[] = [
  { to: '/flows', label: 'Flows', icon: Workflow, visible: () => true, group: 'primary', section: 'build' },
  { to: '/library', label: 'Library', icon: Package, visible: () => true, group: 'primary', section: 'build' },
  { to: '/executions', label: 'Executions', icon: History, visible: (auth) => auth.operator, group: 'primary', section: 'run' },
  { to: '/approvals', label: 'Approvals', icon: ClipboardCheck, visible: (auth) => auth.operator, group: 'primary', section: 'run' },
  { to: '/chat', label: 'Chat', icon: MessageSquare, visible: (auth) => auth.operator, group: 'primary', section: 'run' },
  { to: '/tables', label: 'Tables', icon: Table2, visible: () => true, group: 'primary', section: 'data' },
  { to: '/kv-store', label: 'KV', icon: Braces, visible: () => true, group: 'primary', section: 'data' },
  { to: '/dashboards', label: 'Dashboards', icon: LayoutDashboard, visible: () => true, group: 'primary', section: 'data' },
  { to: '/ai', label: 'AI', icon: Bot, visible: (auth) => auth.editor, group: 'primary', section: 'configure' },
  { to: '/credentials', label: 'Credentials', icon: KeyRound, visible: (auth) => auth.editor, group: 'primary', section: 'configure' },
  { to: '/environments', label: 'Environments', icon: SlidersHorizontal, visible: (auth) => auth.editor, group: 'primary', section: 'configure' },
  { to: '/profile', label: 'My profile', icon: UserRound, visible: () => true, group: 'account' },
  { to: adminSettingsPath, label: 'Admin settings', icon: Settings, visible: (auth) => visibleAdminSettings(auth).length > 0, group: 'account' },
  { to: '/api-tokens', label: 'API tokens', icon: Ticket, visible: () => true, group: 'account' },
  { to: '/mcp-connections', label: 'MCP connections', icon: Plug, visible: () => true, group: 'account' },
  { to: '/licenses', label: 'Open-source licenses', icon: Scale, visible: () => true, group: 'account' },
]

/** Visible primary entries by section, without empty sections. */
export function primaryNavigation(auth: NavigationAuth) {
  return primarySections
    .map((section) => navigation.filter((entry) => entry.group === 'primary' && entry.section === section && entry.visible(auth)))
    .filter((entries) => entries.length)
}
