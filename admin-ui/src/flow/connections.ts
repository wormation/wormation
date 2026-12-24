import type { Connection, Edge } from '@xyflow/vue'

import type { NodeType } from '@/gen/wormation/v1/flow_pb'

import { type EdgeData, graphEdge, port } from './convert'
import { type Config, ERROR, LINK_IN, LINK_OUT, MAIN, inputPorts, outputPorts } from './schema'

type InsertionPorts = { input: string; output: string }

export function insertionPorts(type: NodeType, config: Config, runtimePorts?: string[]): InsertionPorts | undefined {
  // Each end of a link has a paired side that takes no ordinary wire.
  if (type.trigger || type.type === LINK_OUT || type.type === LINK_IN) return
  const input = inputPorts(type, config)[0]
  const outputs = outputPorts(type, config, undefined, runtimePorts)
  const output = outputs.includes(MAIN) ? MAIN : outputs.find((id) => id !== ERROR)
  if (input && output) return { input, output }
}

export function connectionAvailable(c: Connection | Edge, edges: readonly Edge[]): boolean {
  if (c.source === c.target) return false
  const input = port(c.targetHandle)
  // Vue Flow re-validates stored edges. A stored edge never conflicts with itself.
  const self = 'id' in c ? c.id : undefined
  // Named inputs take one edge; main can take several as long as they aren't duplicates.
  return !edges.some((e) =>
    e.id !== self && e.target === c.target && port(e.targetHandle) === input
    && (input !== MAIN || (e.source === c.source && port(e.sourceHandle) === port(c.sourceHandle))),
  )
}

export function sameConnection(a: Edge, b: Edge): boolean {
  return a.id === b.id && a.source === b.source && a.target === b.target
    && port(a.sourceHandle) === port(b.sourceHandle) && port(a.targetHandle) === port(b.targetHandle)
}

/** Build the full replacement before changing the draft. */
export function splitEdge(
  edges: readonly Edge<EdgeData>[],
  edge: Edge<EdgeData>,
  nodeId: string,
  ports: InsertionPorts,
  sourceOutputs: readonly string[],
  targetType: NodeType | undefined,
  targetConfig?: Config,
): Edge<EdgeData>[] | undefined {
  if (!targetType || targetType.trigger || !inputPorts(targetType, targetConfig).includes(port(edge.targetHandle))
    || !sourceOutputs.includes(port(edge.sourceHandle)) || !edges.some((e) => sameConnection(e, edge))) return

  const remaining = edges.filter((e) => e.id !== edge.id)
  const incoming = graphEdge(edge.source, edge.sourceHandle, nodeId, ports.input)
  const outgoing = graphEdge(nodeId, ports.output, edge.target, edge.targetHandle)
  if (!connectionAvailable(incoming, remaining) || !connectionAvailable(outgoing, remaining)) return
  return edges.flatMap((e) => e.id === edge.id ? [incoming, outgoing] : [e])
}
