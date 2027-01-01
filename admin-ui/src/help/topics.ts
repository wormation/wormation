import { docsUrl } from '@/lib/docs'

export interface GuideFigure {
  file: string
  width: number
  height: number
  alt: string
  caption: string
}

export const cliReference = {
  label: 'Read the wormationctl reference',
  href: docsUrl('wormationctl'),
}

export const mcpGuide = {
  label: 'Read the MCP connection guide for agent tools',
  href: docsUrl('ai-agents'),
}

export interface GuideArticle {
  intro: string
  sections: readonly {
    title: string
    id?: string
    paragraphs?: readonly string[]
    steps?: readonly string[]
    figures?: readonly GuideFigure[]
    links?: readonly { label: string; href: string }[]
  }[]
}

interface GuideTopic {
  title: string
  slug: string
  public?: boolean
  load: () => Promise<{ default: GuideArticle }>
}

export const topics = {
  home: { title: 'Guide contents', slug: '', public: true, load: () => import('./articles/home') },
  flows: { title: 'Flows', slug: 'flows', load: () => import('./articles/flows') },
  'flow-archive': { title: 'Flow archive', slug: 'flows/archive', load: () => import('./articles/flow-archive') },
  'flow-health': { title: 'Flow health', slug: 'flows/health', load: () => import('./articles/flow-health') },
  'flow-webhooks': { title: 'Webhooks', slug: 'flows/webhooks', load: () => import('./articles/flow-webhooks') },
  'flow-updates': { title: 'Node updates', slug: 'flows/updates', load: () => import('./articles/flow-updates') },
  'flow-schedules': { title: 'Schedules', slug: 'flows/schedules', load: () => import('./articles/flow-schedules') },
  'data-flow-map': { title: 'Data Flow Map', slug: 'flows/data-flow-map', load: () => import('./articles/data-flow-map') },
  flow: { title: 'Flow editor', slug: 'flows/editor', load: () => import('./articles/flow') },
  library: { title: 'Library', slug: 'library', load: () => import('./articles/library') },
  'ai-overview': { title: 'AI', slug: 'ai/overview', load: () => import('./articles/ai-overview') },
  'used-models': { title: 'Used Models', slug: 'ai/used-models', load: () => import('./articles/used-models') },
  skills: { title: 'Skills', slug: 'ai/skills', load: () => import('./articles/skills') },
  'mcp-servers': { title: 'MCP servers', slug: 'ai/mcp-servers', load: () => import('./articles/mcp-servers') },
  'ai-usage': { title: 'AI usage', slug: 'ai/usage', load: () => import('./articles/ai-usage') },
  'skill-editor': { title: 'Edit skill', slug: 'ai/skills/edit', load: () => import('./articles/skill-editor') },
  'package-draft': { title: 'Package draft', slug: 'library/package-draft', load: () => import('./articles/package-draft') },
  tables: { title: 'Tables', slug: 'tables', load: () => import('./articles/tables') },
  'internal-table': { title: 'Table', slug: 'tables/table', load: () => import('./articles/internal-table') },
  'kv-store': { title: 'KV', slug: 'kv-store', load: () => import('./articles/kv-store') },
  dashboards: { title: 'Dashboards', slug: 'dashboards', load: () => import('./articles/dashboards') },
  dashboard: { title: 'Dashboard', slug: 'dashboards/dashboard', load: () => import('./articles/dashboards') },
  'workflow-chat': { title: 'Chat', slug: 'workflow-chat', load: () => import('./articles/workflow-chat') },
  executions: { title: 'Executions', slug: 'executions', load: () => import('./articles/executions') },
  executionStatistics: { title: 'Execution statistics', slug: 'execution-statistics', load: () => import('./articles/executionStatistics') },
  approvals: { title: 'Approvals', slug: 'approvals', load: () => import('./articles/approvals') },
  credentials: { title: 'Credentials', slug: 'credentials', load: () => import('./articles/credentials') },
  environments: { title: 'Environments', slug: 'environments', load: () => import('./articles/environments') },
  'admin-settings': { title: 'Admin settings', slug: 'admin-settings', load: () => import('./articles/admin-settings') },
  team: { title: 'Team', slug: 'admin-settings/team', load: () => import('./articles/team') },
  plugins: { title: 'Plugins', slug: 'admin-settings/plugins', load: () => import('./articles/plugins') },
  'environment-variables': { title: 'Environment variables', slug: 'admin-settings/environment-variables', load: () => import('./articles/environment-variables') },
  'git-sync': { title: 'Git sync', slug: 'admin-settings/git-sync', load: () => import('./articles/git-sync') },
  'workflow-endpoints': { title: 'MCP workflow endpoints', slug: 'admin-settings/workflow-endpoints', load: () => import('./articles/workflow-endpoints') },
  'flow-assistant': { title: 'Flow assistant', slug: 'admin-settings/flow-assistant', load: () => import('./articles/flow-assistant') },
  'secret-managers': { title: 'Secret managers', slug: 'admin-settings/secret-managers', load: () => import('./articles/secret-managers') },
  'oauth-apps': { title: 'OAuth apps', slug: 'admin-settings/oauth-apps', load: () => import('./articles/oauth-apps') },
  authentication: { title: 'Authentication', slug: 'admin-settings/authentication', load: () => import('./articles/authentication') },
  system: { title: 'System overview', slug: 'admin-settings/system', load: () => import('./articles/system') },
  changelog: { title: 'Changelog', slug: 'admin-settings/changelog', load: () => import('./articles/changelog') },
  workers: { title: 'Workers', slug: 'admin-settings/workers', load: () => import('./articles/workers') },
  tenants: { title: 'Tenants', slug: 'admin-settings/tenants', load: () => import('./articles/tenants') },
  'network-access': { title: 'Network access', slug: 'admin-settings/network-access', load: () => import('./articles/network-access') },
  'tenant-profile': { title: 'Tenant profile', slug: 'admin-settings/tenant-profile', load: () => import('./articles/tenantProfile') },
  retention: { title: 'Retention', slug: 'admin-settings/retention', load: () => import('./articles/retention') },
  'select-tenant': { title: 'Select tenant', slug: 'select-tenant', load: () => import('./articles/selectTenant') },
  'deployment-environment': { title: 'Deployment environment', slug: 'admin-settings/deployment-environment', load: () => import('./articles/deployment-environment') },
  appearance: { title: 'Platform appearance', slug: 'admin-settings/appearance', load: () => import('./articles/appearance') },
  profile: { title: 'My profile', slug: 'profile', load: () => import('./articles/profile') },
  'api-tokens': { title: 'API tokens', slug: 'api-tokens', load: () => import('./articles/api-tokens') },
  'mcp-connections': { title: 'MCP connections', slug: 'mcp-connections', load: () => import('./articles/mcp-connections') },
  account: { title: 'Account controls', slug: 'account', load: () => import('./articles/account') },
  'open-source-licenses': { title: 'Open-source licenses', slug: 'open-source-licenses', public: true, load: () => import('./articles/open-source-licenses') },
  login: { title: 'Sign in', slug: 'sign-in', public: true, load: () => import('./articles/login') },
  invite: { title: 'Invitation', slug: 'invitation', public: true, load: () => import('./articles/invite') },
  'dev-icons': { title: 'Icon gallery', slug: 'dev/icons', public: true, load: () => import('./articles/dev-icons') },
} satisfies Record<string, GuideTopic>

export type GuideTopicId = keyof typeof topics

export interface GuideDestination {
  topic: GuideTopicId
  section?: string
}

const bySlug = new Map<string, GuideTopicId>()
for (const topic in topics) {
  if (isGuideTopicId(topic) && (import.meta.env.DEV || topic !== 'dev-icons')) {
    bySlug.set(topics[topic].slug, topic)
  }
}

export function isGuideTopicId(topic: string): topic is GuideTopicId {
  return Object.hasOwn(topics, topic)
}

export function guideDestination(param: string | string[] | undefined, hash: string): GuideDestination | undefined {
  const topic = bySlug.get(Array.isArray(param) ? param.join('/') : (param ?? ''))
  return topic ? { topic, section: hash.slice(1) || undefined } : undefined
}

export function guideIsPublic(destination: GuideDestination | undefined): boolean {
  if (!destination) return true
  const topic: GuideTopic = topics[destination.topic]
  return topic.public === true
}

export function guideHref({ topic, section }: GuideDestination): string {
  const { slug } = topics[topic]
  return `/help${slug ? `/${slug}` : ''}${section ? `#${encodeURIComponent(section)}` : ''}`
}

export function opensGuideInPlace(event: MouseEvent): boolean {
  return !event.defaultPrevented && event.button === 0 && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey
}
