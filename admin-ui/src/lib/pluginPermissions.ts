import type { PluginVersion } from '@/gen/wormation/v1/plugin_pb'
import { lookupReviews, operationKey } from './lookupReviews'

// Keep in sync with Policy::operations in plugin-host/src/extended.rs.
const execution = new Map<string, [string, string]>([
  ['binary-download', ['Downloads', 'Download a file into the run']],
  ['binary-upload', ['Uploads', 'Send files from the current run']],
  ['binary-upload-form-data', ['Uploads', 'Send one named file in a form']],
  ['binary-upload-raw', ['Uploads', 'Send the file as the entire request body']],
  ['callback-trigger', ['Callbacks', 'Start published flows from an administrator-configured callback']],
  ['protected-input', ['Protected operations', 'Send a bound secret to an approved target']],
  ['protected-forgejo-v2', ['Protected operations', 'Allow scoped Forgejo actions on upgraded workers']],
  ['protected-read', ['Protected operations', 'Read approved public fields without returning secret data']],
  ['protected-forgejo-sign', ['Protected operations', 'Sign approved federation requests as a dedicated Forgejo actor']],
  ['protected-capture', ['Protected operations', 'Seal a newly issued token into an empty destination']],
  ['protected-consume', ['Protected operations', 'Use a sealed credential for the approved verification or runner operation']],
  ['approval', ['Approvals', 'Send approval notifications']],
  ['http-alternative', ['HTTP alternatives', 'Allow an HTTP credential instead of a linked provider account']],
  ['signed-response', ['Signed responses', 'Send a Discord prompt and wait for a signed response']],
  ['forgejo-api', ['API access', 'Use the Forgejo API']],
  ['gitlab-api', ['API access', 'Use the GitLab API']],
  ['github-api', ['API access', 'Use the GitHub API']],
])

function legacyLookup(operation: string) {
  if (/^lookup:repositories:\w+$/.test(operation)) return 'Search Forgejo repositories · GET /api/v1/repos/search → data[].full_name'
  if (/^lookup:projects:\w+$/.test(operation)) return 'Read projects · GET /api/projects → values[].name and ID'
  if (/^lookup:branches:\w+:\w+$/.test(operation)) return 'Read Forgejo branches · GET /api/v1/repos/{owner}/{repo}/branches → name'
  if (/^lookup:labels:\w+:\w+$/.test(operation)) return 'Read Forgejo labels · GET /api/v1/repos/{owner}/{repo}/labels → name'
  if (/^lookup:labelIds:\w+:\w+$/.test(operation)) return 'Read Forgejo labels · GET /api/v1/repos/{owner}/{repo}/labels → name and ID'
}

export function shortKind(plugin: PluginVersion, kind: string) {
  const prefix = `tenantpkg.${plugin.package}.`
  const suffix = `@${plugin.version}:${plugin.digest}`
  return kind.startsWith(prefix) && kind.endsWith(suffix) ? kind.slice(prefix.length, -suffix.length) : kind
}

export interface PermissionRow {
  id: string
  title: string
  description: string
  unavailable: boolean
  members: { key: string; node: string }[]
}

export function permissionRows(plugin: PluginVersion) {
  const reviews = lookupReviews(plugin)
  const operations: PermissionRow[] = []
  const lookups = new Map<string, PermissionRow>()
  const categories = new Map<string, number>()
  for (const op of plugin.operations) {
    const key = operationKey(op)
    const member = { key, node: shortKind(plugin, op.kind) }
    const lookup = op.operation.startsWith('choices:') || op.operation.startsWith('lookup:')
    const review = reviews.get(key)
    const spec = execution.get(op.operation)
    const category = lookup ? 'Field lookups' : spec?.[0] ?? 'Unknown'
    categories.set(category, (categories.get(category) ?? 0) + 1)
    const description = review?.description ?? legacyLookup(op.operation) ?? spec?.[1]
    const row = {
      id: review?.group ?? key,
      title: review?.title ?? op.operation,
      description: description ?? (lookup ? 'Lookup details unavailable.' : 'Unknown permission.'),
      unavailable: !description,
      members: [member],
    }
    if (!lookup) operations.push(row)
    else {
      const existing = lookups.get(row.id)
      if (existing) existing.members.push(member)
      else lookups.set(row.id, row)
    }
  }
  return { operations, lookups: [...lookups.values()], categories }
}
