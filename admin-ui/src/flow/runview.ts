// Pure helpers that turn a run state (statuses and item counts, never item
// data) into what the canvas shows.
import type { FlowNode } from '@/gen/wormation/v1/flow_pb'
import type { NodeRunState, RunState } from '@/gen/wormation/v1/run_pb'

import { port } from './convert'

export const LOG_NODE_TYPE = 'core.log'

export type NodeStatus = 'running' | 'waiting' | 'succeeded' | 'failed' | 'skipped' | 'cancelled'

export const ACTIVE_RUN = ['queued', 'running', 'waiting']

export function isActive(state: RunState | undefined): boolean {
  return !!state?.run && ACTIVE_RUN.includes(state.run.status)
}

export function nodeStates(state: RunState | undefined): Map<string, NodeRunState> {
  return new Map((state?.nodes ?? []).map((n) => [n.nodeId, n]))
}

/** Only a terminal failure with one failed node can be attributed to that node. */
export function failedNode(state: RunState | undefined): NodeRunState | undefined {
  if (state?.run?.status !== 'failed') return undefined
  const failed = state.nodes.filter((node) => node.status === 'failed')
  return failed.length === 1 ? failed[0] : undefined
}

/** Items that travelled along an edge, when the source has output counts. */
export function edgeItems(
  states: ReadonlyMap<string, NodeRunState>,
  edge: { source: string; sourceHandle?: string | null },
): number | undefined {
  const s = states.get(edge.source)
  const count = s?.itemCounts[port(edge.sourceHandle)]
  if (s?.status === 'succeeded') return Number(count ?? 0n)
  return s?.status === 'skipped' && count !== undefined ? Number(count) : undefined
}

/** Total items a node emitted on all ports. */
export function totalItems(s: NodeRunState | undefined): number {
  return s ? Object.values(s.itemCounts).reduce((sum, n) => sum + Number(n), 0) : 0
}

export function debugLogNames(nodes: readonly FlowNode[], onlyNodeId?: string): ReadonlyMap<string, string> {
  const logs = nodes.filter((node) =>
    node.type === LOG_NODE_TYPE && !node.disabled && !node.pinDataJson
    && (onlyNodeId === undefined || node.id === onlyNodeId),
  )
  return new Map(logs.map((node) => [node.id, node.name.trim() || 'Log']))
}

export type DebugEntry = {
  nodeId: string
  name: string
  finishedAt: string
  count: number
}

export function debugEntries(
  states: ReadonlyMap<string, NodeRunState>,
  names: ReadonlyMap<string, string>,
): DebugEntry[] {
  return Array.from(names, ([nodeId, name]) => {
    const node = states.get(nodeId)
    if (node?.status !== 'succeeded' || !node.finishedAt || node.errorCount) return undefined
    return { nodeId, name, finishedAt: node.finishedAt, count: totalItems(node) }
  }).filter((entry) => entry !== undefined)
    .sort((a, b) => Date.parse(b.finishedAt) - Date.parse(a.finishedAt))
}

export function formatTime(rfc3339: string): string {
  if (!rfc3339) return ''
  return new Date(rfc3339).toLocaleString()
}

export function duration(from: string, to: string): string {
  if (!from || !to) return ''
  return formatDuration(new Date(to).getTime() - new Date(from).getTime())
}

export function formatDuration(ms: number): string {
  return ms < 1000 ? `${ms} ms` : ms < 60_000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.round(ms / 60_000)} min`
}
