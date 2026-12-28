import { create } from '@bufbuild/protobuf'
import { pluginClient } from '@/api/client'
import {
  MarketplaceQuerySchema, PluginDisposition, PluginRepositorySchema, type FetchPluginRequest,
  type GetPluginFetchResponse, type MarketplaceInstance, type PluginOrigin, type PluginRepository,
} from '@/gen/wormation/v1/plugin_pb'

export type Target = FetchPluginRequest['target']
export type Remote = Extract<Target, { case: 'github' | 'sourceId' | 'marketplace' }>
export type PluginJob = { id: string; data: GetPluginFetchResponse }

export function existingInstallation(data: GetPluginFetchResponse) {
  return data.comparison !== undefined && data.comparison.disposition !== PluginDisposition.NEW
}

export function repositoryTarget(repo: PluginRepository, instance?: MarketplaceInstance): Remote {
  if (!instance) return { case: 'github', value: repo }
  return { case: 'marketplace', value: create(MarketplaceQuerySchema, {
    instanceId: instance.id, revision: instance.revision, operation: { case: 'repository', value: repo },
  }) }
}

export function originTarget(origin: PluginOrigin, instances: MarketplaceInstance[]): Remote | undefined {
  if (origin.sourceId) return { case: 'sourceId', value: origin.sourceId }
  const instance = instances.find(i => i.enabled && i.id === origin.instanceId)
  if (origin.instanceId && !instance) return
  return repositoryTarget(create(PluginRepositorySchema, { name: origin.repository, id: origin.repositoryId }), instance)
}

export async function pollPlugin(target: Target, page: number, prerelease: boolean, signal: AbortSignal,
  current: () => boolean, progress?: (data: GetPluginFetchResponse) => void, allowCachedVersions = false,
  expectedReleaseRevision?: bigint) {
  const preview = target.case === 'preview' || target.case === 'curated'
  const timeoutMs = preview ? 900_000 : 100_000
  const { id } = await pluginClient.fetchPlugin({ target, page, prerelease, allowCachedVersions, expectedReleaseRevision }, { signal, timeoutMs })
  const start = Date.now()
  while (Date.now() - start < timeoutMs) {
    const slow = preview && Date.now() - start >= 15_000
    await new Promise(resolve => setTimeout(resolve, slow ? 3000 : 1000))
    if (!current() || signal.aborted) throw new Error('Search cancelled')
    const data = await pluginClient.getPluginFetch({ id }, { signal, timeoutMs: Math.max(1, timeoutMs - (Date.now() - start)) })
    if (!current() || signal.aborted) throw new Error('Search cancelled')
    progress?.(data)
    if (data.error) throw new Error(data.error)
    if (data.ready) return { id, data }
  }
  throw new Error('Fetch still pending. Check worker availability and retry.')
}
