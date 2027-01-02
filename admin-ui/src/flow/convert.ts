// Maps between the API's Flow message and Vue Flow's nodes/edges.
import { create } from '@bufbuild/protobuf'
import type { Edge, Node } from '@xyflow/vue'

import { type Flow, FlowEdgeSchema, FlowNodeSchema, type NodeDescription, type NodeSettings } from '@/gen/wormation/v1/flow_pb'

import { type Config, ERROR, MAIN } from './schema'
import { noteSize } from './stickyNote'
import { absolute, arrangeFrames, GROUP, ownsBody } from './frames'

// Type aliases (not interfaces) so they satisfy xyflow's Record<string, unknown>.
export type NodeData = {
  /** Preserve definition order when Vue Flow needs parents before children. */
  definitionIndex?: number
  frameMinimum?: { width: number; height: number }
  /** Node type id, e.g. "core.set". */
  type: string
  behaviorVersion?: number
  config: Config
  disabled: boolean
  settings?: NodeSettings
  name?: string
  description?: NodeDescription
  pinData?: string
  runtimePorts?: string[]
}

export type EdgeData = {
  /** Items that passed along this edge in the displayed run. */
  items?: number
}

export const NODE_COMPONENT = 'wormation'

export function parseConfig(json: string): Config {
  return tryParseConfig(json) ?? {}
}

/** Temporary edits need to distinguish malformed input from an empty object. */
export function tryParseConfig(json: string): Config | undefined {
  if (!json.trim()) return undefined
  try {
    const value: unknown = JSON.parse(json)
    if (isConfig(value)) return value
  } catch {
    return undefined
  }
}

function isConfig(value: unknown): value is Config {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

export function port(p: string | null | undefined): string {
  return p || MAIN
}

export function graphEdge(
  from: string,
  fromPort: string | null | undefined,
  to: string,
  toPort: string | null | undefined,
): Edge<EdgeData> {
  const sourceHandle = port(fromPort)
  const targetHandle = port(toPort)
  return {
    id: `${from}:${sourceHandle}->${to}:${targetHandle}`,
    source: from,
    target: to,
    sourceHandle,
    targetHandle,
    data: {},
    type: 'smoothstep',
    pathOptions: { borderRadius: 16 },
    class: sourceHandle === ERROR ? 'error-edge' : undefined,
    // Vue Flow emits `tabIndex`, but the SVG edge needs lowercase `tabindex`.
    domAttributes: { tabindex: 0 },
  }
}

export function toGraph(flow: Pick<Flow, 'nodes' | 'edges'>): { nodes: Node<NodeData>[]; edges: Edge<EdgeData>[] } {
  const graph = {
    nodes: flow.nodes.map((n) => {
      const config = parseConfig(n.configJson)
      return {
        id: n.id,
        type: NODE_COMPONENT,
        ...(n.type === 'core.note' ? noteSize(config) : {}),
        position: { x: n.x, y: n.y },
        data: {
          type: n.type, config, disabled: n.disabled, name: n.name, pinData: n.pinDataJson,
          behaviorVersion: n.behaviorVersion,
          ...(n.description && { description: n.description }),
          ...(n.settings ? { settings: n.settings } : {}),
        },
      }
    }),
    edges: flow.edges.map((e) => graphEdge(e.from, e.fromPort, e.to, e.toPort)),
  }
  return flow.nodes.some(n => ownsBody(n.type) || n.type === GROUP) ? arrangeFrames(graph.nodes, graph.edges) : graph
}

export function fromGraph(nodes: Node<NodeData>[], edges: Edge<EdgeData>[]) {
  const byId = new Map(nodes.map(n => [n.id, n]))
  const ordered = nodes.some(n => n.data?.definitionIndex !== undefined)
    ? [...nodes].sort((a, b) => (a.data?.definitionIndex ?? Infinity) - (b.data?.definitionIndex ?? Infinity))
    : nodes
  const wire = (p: string | null | undefined) => (port(p) === MAIN ? '' : port(p))
  return {
    nodes: ordered.map((n) =>
      create(FlowNodeSchema, {
        id: n.id,
        type: n.data?.type ?? '',
        behaviorVersion: n.data?.behaviorVersion,
        configJson: n.data && Object.keys(n.data.config).length ? JSON.stringify(n.data.config) : '',
        settings: n.data?.settings,
        name: n.data?.name,
        description: n.data?.description?.text.trim() ? n.data.description : undefined,
        pinDataJson: n.data?.pinData,
        disabled: n.data?.disabled,
        x: Math.round(n.parentId ? absolute(n, byId).x : n.position.x),
        y: Math.round(n.parentId ? absolute(n, byId).y : n.position.y),
      }),
    ),
    edges: edges.map((e) =>
      create(FlowEdgeSchema, {
        from: e.source,
        to: e.target,
        fromPort: wire(e.sourceHandle),
        toPort: wire(e.targetHandle),
      }),
    ),
  }
}

/** A node id like `http1` that is not taken yet. */
export function nextNodeId(type: string, taken: Iterable<string>): string {
  const base = (type.split('@')[0]?.split('.').pop() ?? 'node').replace(/[^a-z0-9]/gi, '') || 'node'
  const used = new Set(taken)
  let i = 1
  while (used.has(`${base}${i}`)) i++
  return `${base}${i}`
}
