// Quick add: create a node from a connector and connect it in one edit.
import type { Connection } from '@xyflow/vue'
import type { ComputedRef, InjectionKey } from 'vue'

import type { NodeType } from '@/gen/wormation/v1/flow_pb'

import { port } from './convert'
import { type Config, MAIN, inputPorts, outputPorts, wirePorts } from './schema'

export type XY = { x: number; y: number }

/** A handle of an existing node that the new node connects to. */
export type QuickAddLink = { nodeId: string; port: string; side: 'source' | 'target' }

/** Editor hooks for the "+" stub next to unconnected outputs in `FlowNode`. */
export type QuickAddApi = {
  enabled: ComputedRef<boolean>
  /** Keys `${nodeId}\u0000${port}` of output ports that already have an edge. */
  connectedOutputs: ComputedRef<Set<string>>
  open: (nodeId: string, port: string, anchor: HTMLElement) => void
  /** Node a connection drag would connect to right now, and whether that is allowed. */
  connectTarget: ComputedRef<{ nodeId: string; valid: boolean } | undefined>
}
export const quickAddKey: InjectionKey<QuickAddApi> = Symbol('quickAdd')
export const outputKey = (nodeId: string, portId: string) => `${nodeId}\u0000${portId}`

/** Matches `FlowNode`: tile width and the handle spacing within the tile. */
export const NODE_WIDTH = 108
export function tileHeight(inputs: number, outputs: number) {
  return Math.max(88, 26 * Math.max(inputs, outputs) + 20)
}

/** Edge between the link's node and a new node of `type`, using the new node's first matching port. */
export function quickAddConnection(type: NodeType | undefined, config: Config, id: string, link: QuickAddLink): Connection | undefined {
  if (link.side === 'source') {
    const to = wirePorts(type, config).inputs[0]
    return to ? { source: link.nodeId, sourceHandle: link.port, target: id, targetHandle: to } : undefined
  }
  const from = wirePorts(type, config).outputs[0]
  return from ? { source: id, sourceHandle: from, target: link.nodeId, targetHandle: link.port } : undefined
}

/**
 * Flow position for a new node dropped at `point`: its first input handle lands on the point
 * after an output drag, its first output handle after an input drag, and its centre otherwise.
 */
export function placeAtPoint(type: NodeType | undefined, config: Config, point: XY, side?: QuickAddLink['side'], runtimePorts?: string[]): XY {
  const ins = inputPorts(type, config).length
  const outs = outputPorts(type, config, undefined, runtimePorts).length
  const height = tileHeight(ins, outs)
  if (side === 'source') return { x: point.x, y: point.y - height / (ins + 1) }
  if (side === 'target') return { x: point.x - NODE_WIDTH, y: point.y - height / (outs + 1) }
  return { x: point.x - NODE_WIDTH / 2, y: point.y - height / 2 }
}

/** Named inputs (Merge) take one edge; `main` takes many. */
export function inputPortFree(edges: readonly { target: string; targetHandle?: string | null }[], nodeId: string, portId: string) {
  return portId === MAIN || !edges.some((e) => e.target === nodeId && port(e.targetHandle) === portId)
}

/** True if a node at `pos` would overlap one of `others` (rough tile box including the caption). */
export function overlaps(pos: XY, others: readonly { position: XY }[]) {
  return others.some((n) => Math.abs(n.position.x - pos.x) < NODE_WIDTH + 12 && Math.abs(n.position.y - pos.y) < 100)
}
