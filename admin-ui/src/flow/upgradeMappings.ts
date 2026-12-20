import type { NodeType, PluginUpgradeSelection } from '@/gen/wormation/v1/flow_pb'
import { parseConfig } from './convert'

type Pin = Pick<PluginUpgradeSelection, 'nodeId' | 'source' | 'target'>
export type Mapping = { id: string, from: string, to: string }

export function safeUpgradeField(descriptor: NodeType | undefined, name: string) {
  if (!descriptor || !/^[\w.-]{1,96}$/.test(name) ||
      /credential|secret|password|token|apikey|^(constructor|prototype|proto)$/i.test(name.replace(/[_-]/g, '')) ||
      descriptor.credentials.some(c => c.field === name)) return false
  const fields: unknown = parseConfig(descriptor.configSchemaJson).fields
  return Array.isArray(fields) && fields.some((f: unknown) =>
    typeof f === 'object' && f !== null && 'name' in f && f.name === name &&
    'type' in f && typeof f.type === 'string' && /^[\w.-]{1,96}$/.test(f.type) &&
    !['credential', 'password', 'secret'].includes(f.type.toLowerCase()) &&
    !('secret' in f && f.secret) && !('sensitive' in f && f.sensitive))
}

export function mappings(
  response: string, selection: readonly Pin[], edits: ReadonlyMap<string, string>,
  allowed: (kind: string, name: string) => boolean,
): Mapping[] {
  const data: unknown = JSON.parse(response)
  if (!Array.isArray(data) || data.length > 100) throw new Error('Invalid suggestions.')
  const entries: readonly unknown[] = data
  const result: Mapping[] = []
  for (const entry of entries) {
    if (!entry || typeof entry !== 'object' || Object.keys(entry).length !== 3 ||
        !('index' in entry) || !('from' in entry) || !('to' in entry)) continue
    const { index, from, to } = entry
    if (typeof index !== 'number' || typeof from !== 'string' || typeof to !== 'string') continue
    if (!Number.isInteger(index)) continue
    const item = selection[index]
    if (!item || !allowed(item.source, from) || !allowed(item.target, to)) continue
    const config = parseConfig(edits.get(item.nodeId) ?? '')
    if (!Object.hasOwn(config, from) || Object.hasOwn(config, to)) continue
    if (result.some(m => m.id === item.nodeId && (m.from === from || m.to === to))) continue
    result.push({ id: item.nodeId, from, to })
  }
  return result
}
