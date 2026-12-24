import { equals } from '@bufbuild/protobuf'
import type { ComputedRef, InjectionKey } from 'vue'

import type { AssistantPurpose } from '@/gen/wormation/v1/assistant_pb'
import { type Flow, FlowNodeSchema } from '@/gen/wormation/v1/flow_pb'
import { renamedNodes } from './nodeId'

export type AssistantEntry = {
  purpose: AssistantPurpose
  prompt?: string
  nodeId?: string
}

export const editorAssistant: InjectionKey<ComputedRef<((entry: AssistantEntry) => void) | undefined>> = Symbol('editor assistant')
export const expressionDraft: InjectionKey<ComputedRef<(() => Flow) | undefined>> = Symbol('expression draft')

export function draftChanges(base: Flow, preview: Flow) {
  const before = new Map(base.nodes.map((node) => [node.id, node]))
  const after = new Map(preview.nodes.map((node) => [node.id, node]))
  const edgeKey = (edge: Flow['edges'][number]) => JSON.stringify([edge.from, edge.fromPort, edge.to, edge.toPort])
  const oldEdges = new Set(base.edges.map(edgeKey))
  const newEdges = new Set(preview.edges.map(edgeKey))
  const renamed = renamedNodes(base, preview)
  return {
    renamed,
    added: preview.nodes.filter((node) => !before.has(node.id) && !renamed.some(({ to }) => to === node.id)),
    removed: base.nodes.filter((node) => !after.has(node.id) && !renamed.some(({ from }) => from === node.id)),
    changed: preview.nodes.filter((node) => {
      const current = before.get(node.id)
      return current && (!equals(FlowNodeSchema, { ...current, configJson: '' }, { ...node, configJson: '' })
        || canonicalConfig(current.configJson) !== canonicalConfig(node.configJson))
    }),
    addedConnections: [...newEdges].filter((edge) => !oldEdges.has(edge)).length,
    removedConnections: [...oldEdges].filter((edge) => !newEdges.has(edge)).length,
  }
}

function canonicalConfig(text: string) {
  try {
    const value: unknown = JSON.parse(text || '{}')
    return JSON.stringify(value, (_, member: unknown): unknown => {
      if (typeof member === 'object' && member && !Array.isArray(member)) {
        return Object.fromEntries(Object.entries(member).sort(([a], [b]) => a.localeCompare(b)))
      }
      return member
    })
  } catch {
    return text
  }
}
