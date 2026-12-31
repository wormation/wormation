// Pure rules that decide which stored run supplies a node's input and output.
// Records hold statuses, counts and digests of the executed steps, never items.
import { toJson } from '@bufbuild/protobuf'
import type { Edge, Node } from '@xyflow/vue'

import { type Flow, NodeSettingsSchema } from '@/gen/wormation/v1/flow_pb'
import type { NodeRunState, RunState } from '@/gen/wormation/v1/run_pb'

import { type NodeData, port, toGraph } from './convert'
import { type Pins, readPins } from './pins'
import { edgeItems, nodeStates, totalItems } from './runview'

export interface StepMark {
  type: string
  version: number
  disabled: boolean
  /** Digest of configuration and settings. */
  step: string
  /** Digest of the pinned items, empty when the node is not pinned. */
  pin: string
  /** Pinned outputs, including ports with zero items. */
  pinPorts?: string[]
}
interface Wire { from: string; port: string; to: string; toPort: string }
export interface GraphMark {
  steps: ReadonlyMap<string, StepMark>
  wires: readonly Wire[]
  environment: string
  timezone: string
}
export interface RunRecord {
  id: string
  /** Runs started in this editor can be reused directly. Others replay as history. */
  editor: boolean
  graph: GraphMark
  state?: RunState
  /** Set when the run stopped before a node or tested only that node. */
  partial?: { nodeId: string; action: 'input' | 'test' }
}

/** JSON with sorted keys, so stored and local copies of a value compare equal. */
export function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(',')}]`
  if (value !== null && typeof value === 'object') {
    return `{${Object.entries(value).filter(([, entry]) => entry !== undefined)
      .sort(([a], [b]) => a < b ? -1 : 1).map(([key, entry]) => `${JSON.stringify(key)}:${canonical(entry)}`).join(',')}}`
  }
  return JSON.stringify(value) ?? 'null'
}

/** A short digest (cyrb53). Records must not retain configurations or pinned items. */
function digest(text: string) {
  let a = 0xdeadbeef
  let b = 0x41c6ce57
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i)
    a = Math.imul(a ^ code, 2654435761)
    b = Math.imul(b ^ code, 1597334677)
  }
  a = Math.imul(a ^ (a >>> 16), 2246822507) ^ Math.imul(b ^ (b >>> 13), 3266489909)
  b = Math.imul(b ^ (b >>> 16), 2246822507) ^ Math.imul(a ^ (a >>> 13), 3266489909)
  return `${text.length}:${(4294967296 * (2097151 & b) + (a >>> 0)).toString(36)}`
}

/** Empty ports supply no items, exactly like omitted ones. */
export function pinDigest(pins: Pins) {
  const ports = Object.fromEntries(Object.entries(pins).filter(([, items]) => items.length))
  return digest(canonical(ports))
}

// Dragging and selecting keep a node's data object, so its digest can be reused.
const marks = new WeakMap<NodeData, StepMark>()
function markStep(data: NodeData): StepMark {
  let mark = marks.get(data)
  if (!mark) {
    let pin = ''
    let pinPorts: string[] | undefined
    try {
      const pins = readPins(data.pinData)
      if (data.pinData) {
        pinPorts = Object.keys(pins).sort()
        if (pinPorts.length) pin = pinDigest(pins)
      }
    } catch {
      pin = 'invalid'
    }
    mark = {
      type: data.type, version: data.behaviorVersion ?? 0, disabled: !!data.disabled, pin, pinPorts,
      step: digest(canonical([data.config, data.settings ? toJson(NodeSettingsSchema, data.settings) : {}])),
    }
    marks.set(data, mark)
  }
  return mark
}

export function markGraph(
  nodes: readonly Node<NodeData>[], edges: readonly Edge[], environment = '', timezone = 'UTC',
): GraphMark {
  return {
    steps: new Map(nodes.flatMap(({ id, data }) => data && data.type !== 'core.note' ? [[id, markStep(data)] as const] : [])),
    wires: edges.map((edge) => ({
      from: edge.source, port: port(edge.sourceHandle), to: edge.target, toPort: port(edge.targetHandle),
    })),
    environment: environment === 'default' ? '' : environment,
    timezone,
  }
}

export function markFlow(flow: Flow, timezone = flow.settings?.timezone ?? 'UTC') {
  const { nodes, edges } = toGraph(flow)
  return markGraph(nodes, edges, flow.settings?.environment, timezone)
}

const incoming = (graph: GraphMark, id: string) => graph.wires.filter(({ to }) => to === id)
const wiring = (graph: GraphMark, id: string) => canonical(incoming(graph, id).map((wire) => canonical(wire)).sort())

export function ancestors(graph: GraphMark, id: string) {
  const found = new Set<string>()
  const pending = [id]
  for (const next of pending) {
    for (const { from } of incoming(graph, next)) {
      if (found.has(from) || from === id) continue
      found.add(from)
      pending.push(from)
    }
  }
  return found
}

function reachable(graph: GraphMark, trigger: string) {
  const found = new Set([trigger])
  for (const id of found) for (const { from, to } of graph.wires) if (from === id) found.add(to)
  return found
}

/** The node as the run executed it, unless it was added or replaced since. */
export function executedStep(record: RunRecord, draft: GraphMark, id: string) {
  const mark = record.graph.steps.get(id)
  return mark && mark.type === draft.steps.get(id)?.type ? mark : undefined
}

export function nodeState(record: RunRecord, id: string): NodeRunState | undefined {
  return nodeStates(record.state).get(id)
}

/** Whether this one run finished every step that feeds the node and at least one reached it. */
export function coversInput(record: RunRecord, draft: GraphMark, id: string) {
  const run = record.state?.run
  if (!run || run.dataDiscarded || !executedStep(record, draft, id)) return false
  const sources = incoming(record.graph, id)
  const reached = run.triggerNodeId ? reachable(record.graph, run.triggerNodeId) : undefined
  const states = nodeStates(record.state)
  let delivered = false
  for (const { from, port } of sources) {
    const state = states.get(from)
    if (!state) {
      if (reached && !reached.has(from)) continue
      return false
    }
    if (!['succeeded', 'skipped'].includes(state.status)) return false
    delivered ||= edgeItems(states, { source: from, sourceHandle: port }) !== undefined
  }
  return delivered
}

export function inputItems(record: RunRecord, id: string) {
  const states = nodeStates(record.state)
  return incoming(record.graph, id)
    .reduce((total, { from, port }) => total + (edgeItems(states, { source: from, sourceHandle: port }) ?? 0), 0)
}

/** Pins whose items are known to come from a run, as node ID to run ID. */
export type PinOrigins = (nodeId: string) => string | undefined

/**
 * Explains why the draft would no longer produce this input. A pin that still equals the
 * run's own output changes nothing. The node's own parameters do not affect its input.
 */
export function staleInput(record: RunRecord, draft: GraphMark, id: string, origins: PinOrigins): string | undefined {
  if (record.graph.environment !== draft.environment) return 'The environment changed.'
  if (record.graph.timezone !== draft.timezone) return 'The time zone changed.'
  if (wiring(record.graph, id) !== wiring(draft, id)) return 'The input connections changed.'
  const manual = record.state?.run?.mode === 'manual'
  for (const step of ancestors(draft, id)) {
    const now = draft.steps.get(step)
    const then = record.graph.steps.get(step)
    if (!now || !then || now.type !== then.type || now.version !== then.version
      || wiring(record.graph, step) !== wiring(draft, step)) return 'The steps before this node changed.'
    // Production runs ignore pins.
    if (now.pin !== (manual ? then.pin : '')) {
      if (now.pin && !now.disabled && !then.disabled && origins(step) === record.id) continue
      return 'Pinned data before this node changed.'
    }
    if (now.disabled !== then.disabled || (now.step !== then.step && !(now.pin && !now.disabled))) {
      return 'The steps before this node changed.'
    }
  }
}

export function staleOutput(record: RunRecord, draft: GraphMark, id: string, origins: PinOrigins) {
  const now = draft.steps.get(id)
  const then = record.graph.steps.get(id)
  if (now && then && (now.step !== then.step || now.version !== then.version || now.disabled !== then.disabled)) {
    return 'This node changed.'
  }
  return staleInput(record, draft, id, origins)
}

/** Whether the node finished and its output can be shown, pinned or replayed. */
export function hasOutput(record: RunRecord, draft: GraphMark, id: string) {
  const state = nodeState(record, id)
  if (!state || record.state?.run?.dataDiscarded || !executedStep(record, draft, id)) return false
  return state.status === 'succeeded' || (state.status === 'skipped' && totalItems(state) > 0)
}

/**
 * Statuses for the canvas. Tests of single nodes add to older results; a complete run
 * replaces them. Results that do not belong to the current run are marked as recorded.
 */
export function canvasStates(records: readonly RunRecord[], draft: GraphMark, current: string | undefined) {
  const states = new Map<string, NodeRunState>()
  const recorded = new Set<string>()
  for (const record of records) {
    for (const state of record.state?.nodes ?? []) {
      if (states.has(state.nodeId) || !executedStep(record, draft, state.nodeId)) continue
      states.set(state.nodeId, state)
      if (record.id !== current) recorded.add(state.nodeId)
    }
    if (!record.partial) break
  }
  return { states, recorded }
}

/** Steps of the executed definition that the draft removed, replaced or reconfigured. */
export function changedSteps(record: RunRecord, draft: GraphMark) {
  let count = 0
  for (const [id, then] of record.graph.steps) {
    const now = draft.steps.get(id)
    if (!now || now.type !== then.type || now.step !== then.step || now.disabled !== then.disabled
      || now.version !== then.version || wiring(record.graph, id) !== wiring(draft, id)) count++
  }
  return count
}

/** Mirrors the server: a file reference belongs to its run and cannot be copied. */
export function hasBinary(value: unknown): boolean {
  if (Array.isArray(value)) return value.some(hasBinary)
  if (value === null || typeof value !== 'object') return false
  if ('binary' in value) {
    const file = value.binary
    if (file !== null && typeof file === 'object' && 'id' in file && 'size' in file
      && typeof file.size === 'number' && typeof file.id === 'string' && /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(file.id)) return true
  }
  return Object.values(value).some(hasBinary)
}
