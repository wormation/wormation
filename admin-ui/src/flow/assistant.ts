import { equals } from '@bufbuild/protobuf'
import type { ComputedRef, InjectionKey } from 'vue'

import { type AssistantPinMapping, AssistantPinMappingSchema, AssistantPurpose } from '@/gen/wormation/v1/assistant_pb'
import { type Flow, FlowNodeSchema, FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { renamedNodes } from './nodeId'
import { readPins } from './pins'

export type AssistantEntry = {
  purpose: AssistantPurpose
  prompt?: string
  nodeId?: string
}

export const editorAssistant: InjectionKey<ComputedRef<((entry: AssistantEntry) => void) | undefined>> = Symbol('editor assistant')
export const expressionDraft: InjectionKey<ComputedRef<(() => Flow) | undefined>> = Symbol('expression draft')

export function assistantError(message: string) {
  return /(?:http(?: status)? 413\b|request entity too large|payload too large|decoded message length too large|message larger than max)/i.test(message)
    ? 'The assistant request exceeds the server or proxy size limit. Shorten the message or reduce large node configurations.'
    : message
}

/** Project before encoding. A patch must still validate every pinned port. */
export function assistantDraft(base: Flow, purpose: AssistantPurpose, ports?: (id: string) => readonly string[] | undefined): Flow {
  const patch = purpose === AssistantPurpose.EDIT || purpose === AssistantPurpose.CONFIGURE
  const nodes = base.nodes.map(node => {
    let pinDataJson = ''
    if (patch && node.pinDataJson) {
      const keys = ports?.(node.id) ?? Object.keys(readPins(node.pinDataJson)).sort()
      if (keys.length) pinDataJson = JSON.stringify(Object.fromEntries(keys.map(key => [key, []])))
    }
    return { ...node, pinDataJson }
  })
  return { ...base, nodes }
}

export type Proposal = {
  id: string
  base: Flow
  sent: Flow
  preview: Flow
  mapping?: AssistantPinMapping
}

export function requireCurrent(proposal: Proposal, current: Flow) {
  if (!equals(FlowSchema, proposal.base, current)) {
    throw new Error('The draft has changed. Request a fresh proposal.')
  }
}

/** Only the server knows whether a reused ID represents the same node. */
export function restorePins({ base, sent, preview, mapping }: Proposal): Flow {
  const pinned = new Set(sent.nodes.filter(n => n.pinDataJson).map(n => n.id))
  if (pinned.size && !mapping) throw new Error('Update the server before applying suggestions to a pinned flow.')
  const originals = new Map(base.nodes.map(n => [n.id, n.pinDataJson]))
  const owners = new Map<string, string>()
  const invalid = 'The proposed pinned outputs do not match the draft. Request a fresh proposal.'
  for (const { originalId, currentId } of mapping?.entries ?? []) {
    if (!pinned.delete(originalId) || owners.has(currentId)) throw new Error(invalid)
    owners.set(currentId, originalId)
  }
  const before = new Map(sent.nodes.map(n => [n.id, n]))
  const nodes = preview.nodes.map(node => {
    const owner = owners.get(node.id)
    if (owner === undefined) {
      if (node.pinDataJson) throw new Error(invalid)
      return node
    }
    owners.delete(node.id)
    const source = before.get(owner)
    const pinDataJson = originals.get(owner)
    if (!source || !pinDataJson || source.type !== node.type
      || canonicalConfig(source.pinDataJson) !== canonicalConfig(node.pinDataJson)) throw new Error(invalid)
    return { ...node, pinDataJson }
  })
  if (owners.size || preview.id !== base.id || new Set(nodes.map(n => n.id)).size !== nodes.length) throw new Error(invalid)
  return { ...preview, nodes }
}

export function appliedDraft(proposal: Proposal, draft: Flow, mapping?: AssistantPinMapping): Flow {
  const matches = proposal.mapping && mapping ? equals(AssistantPinMappingSchema, proposal.mapping, mapping) : proposal.mapping === mapping
  if (!equals(FlowSchema, proposal.preview, draft) || !matches) {
    throw new Error('The result differs from the preview. Request a fresh proposal.')
  }
  return restorePins(proposal)
}

export function draftChanges({ sent: base, preview, mapping }: Proposal) {
  const before = new Map(base.nodes.map((node) => [node.id, node]))
  const after = new Map(preview.nodes.map((node) => [node.id, node]))
  const edgeKey = (edge: Flow['edges'][number]) => JSON.stringify([edge.from, edge.fromPort, edge.to, edge.toPort])
  const oldEdges = new Set(base.edges.map(edgeKey))
  const newEdges = new Set(preview.edges.map(edgeKey))
  const owners = new Map(mapping?.entries.map(entry => [entry.originalId, entry.currentId]))
  const removedPins = base.nodes.filter(node => node.pinDataJson && !owners.has(node.id))
  const renamed = [
    ...Array.from(owners, ([from, to]) => ({ from, to })).filter(change => change.from !== change.to),
    ...renamedNodes(base, preview).filter(change => !before.get(change.from)?.pinDataJson && !after.get(change.to)?.pinDataJson),
  ]
  // An ID vacated by a rename or removal can belong to a new node in the same edit.
  const previous = new Map(renamed.map(({ from, to }) => [to, from]))
  const removed = new Set(removedPins.map(node => node.id))
  const moved = new Set(renamed.map(({ from }) => from))
  for (const node of base.nodes) {
    if (moved.has(node.id) || removed.has(node.id)) continue
    if (!after.has(node.id) || previous.has(node.id)) removed.add(node.id)
    else previous.set(node.id, node.id)
  }
  return {
    removedPins,
    renamed,
    added: preview.nodes.filter(node => !previous.has(node.id)),
    removed: base.nodes.filter(node => removed.has(node.id)),
    changed: preview.nodes.filter((node) => {
      const id = previous.get(node.id)
      if (id === undefined) return false
      const current = before.get(id)
      // Pin changes are reported separately. JSON key order can differ between clients.
      return current && (!equals(FlowNodeSchema, { ...current, id: node.id, configJson: '', pinDataJson: '' }, { ...node, configJson: '', pinDataJson: '' })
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
