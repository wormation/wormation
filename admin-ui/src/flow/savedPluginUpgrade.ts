import { assistantClient, flowClient } from '@/api/client'
import { AssistantPurpose } from '@/gen/wormation/v1/assistant_pb'
import type { NodeType, PluginUpgradeFlow, ReviewPluginUpgradeResponse } from '@/gen/wormation/v1/flow_pb'
import type { PluginVersion } from '@/gen/wormation/v1/plugin_pb'
import { parseConfig } from './convert'
import { mappings, safeUpgradeField, type Mapping } from './upgradeMappings'

type Choice = { nodeId: string; source: string; target: string; configJson?: string }
type Consumer = { id: string; name: string }
export type DraftUpgrade = {
  flow: PluginUpgradeFlow
  selection: Choice[]
  names: Map<string, string>
  downstream: Consumer[]
  suggestions: Mapping[]
  accepted: Mapping[]
  edits: Map<string, string>
  guidance: string
  preview?: ReviewPluginUpgradeResponse
}

// Use the original stored definition for both review and apply, even when
// GetFlow omits e.g. pinned run data. Only submit config for accepted moves.
export async function reviewDraft(draft: DraftUpgrade, signal: AbortSignal) {
  draft.preview = undefined
  const { id, draftVersion } = draft.flow
  const result = await flowClient.reviewPluginUpgrade({
    flow: { id, draftVersion }, savedDraft: true, selection: draft.selection,
  }, { signal })
  signal.throwIfAborted()
  draft.preview = result
}

export async function prepareDraft(
  flow: PluginUpgradeFlow, selected: Set<string> | undefined, source: PluginVersion, target: PluginVersion,
  types: Map<string, NodeType>, useAI: boolean, signal: AbortSignal,
): Promise<DraftUpgrade> {
  const { flow: saved } = await flowClient.getFlow({ id: flow.id }, { signal })
  if (!saved || saved.draftVersion !== flow.draftVersion || saved.packageSnapshot) {
    throw new Error('Draft changed. Check again and review the current revision.')
  }
  const nodes = saved.nodes.filter(n => source.kinds.includes(n.type) && (!selected || selected.has(n.id)))
  if (!nodes.length || nodes.length > 100 || nodes.length !== (selected?.size ?? Number(flow.draftNodes))) {
    throw new Error('Select between 1 and 100 current draft nodes.')
  }
  const ids = new Set(nodes.map(n => n.id))
  const consumers = new Set(saved.edges.filter(e => ids.has(e.from)).map(e => e.to))
  const draft: DraftUpgrade = {
    flow, suggestions: [], accepted: [], guidance: '', edits: new Map(),
    names: new Map(nodes.map(n => [n.id, n.name || n.id])),
    downstream: saved.nodes.filter(n => consumers.has(n.id)).map(n => ({ id: n.id, name: n.name || n.id })),
    selection: nodes.map(n => ({
      nodeId: n.id, source: n.type,
      // The server checks exact membership and export. A missing export
      // still gets a per-node diagnostic alongside the other selections.
      target: `${n.type.slice(0, n.type.lastIndexOf('@'))}@${target.version}:${target.digest}`,
    })),
  }
  await reviewDraft(draft, signal)
  const unresolved = new Set(draft.preview?.diagnostics.filter(d => d.status === 'Needs input').map(d => d.nodeId))
  const upgrades = draft.selection.filter(s => unresolved.has(s.nodeId))
  if (!useAI || !upgrades.length) return draft
  for (const n of nodes) if (unresolved.has(n.id)) draft.edits.set(n.id, n.configJson)
  try {
    // Only the pins are forwarded to the existing schema-only prompt.
    for await (const event of assistantClient.chat({
      draft: { id: flow.id }, purpose: AssistantPurpose.PLUGIN_UPGRADE, upgrades,
    }, { signal, timeoutMs: 90000 })) {
      if (event.status === 'failed') throw new Error('Assistant unavailable')
      if (event.expression) {
        draft.suggestions = mappings(event.expression, upgrades, draft.edits,
          (kind, name) => safeUpgradeField(types.get(kind), name))
      }
    }
    if (!draft.suggestions.length) draft.guidance = 'No safe field mappings found. Review in the editor.'
  } catch {
    signal.throwIfAborted()
    draft.suggestions = []
    draft.guidance = 'Assistant unavailable or invalid response. Continue in the editor.'
  }
  return draft
}

export async function acceptMove(draft: DraftUpgrade, move: Mapping, signal: AbortSignal) {
  const choice = draft.selection.find(s => s.nodeId === move.id)
  const config = parseConfig(draft.edits.get(move.id) ?? '')
  if (!choice || !draft.suggestions.includes(move) || !Object.hasOwn(config, move.from) || Object.hasOwn(config, move.to)) {
    throw new Error('Mapping changed. Prepare the draft again.')
  }
  config[move.to] = config[move.from]
  delete config[move.from]
  choice.configJson = JSON.stringify(config)
  draft.edits.set(move.id, choice.configJson)
  draft.accepted.push(move)
  draft.suggestions = draft.suggestions.filter(m => m !== move)
  await reviewDraft(draft, signal)
}

export function ready(draft: DraftUpgrade) {
  return !!draft.preview?.review && draft.preview.patch.length === draft.selection.length &&
    draft.preview.diagnostics.length === draft.selection.length && draft.preview.diagnostics.every(d => d.status === 'Ready')
}

export async function saveDraft(draft: DraftUpgrade, signal: AbortSignal) {
  if (!ready(draft) || !draft.preview) throw new Error('Review this draft again.')
  const { id, draftVersion } = draft.flow
  const { review } = draft.preview
  draft.preview = undefined
  return flowClient.applyPluginUpgrade({
    flowId: id, draftVersion, selection: draft.selection, review,
  }, { signal })
}
