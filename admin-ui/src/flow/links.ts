// Link Out and Link In stand in for a long wire. Each pairing is an ordinary
// edge between their main ports, so the edge list is the only source of truth.
import type { Connection, Edge } from '@xyflow/vue'

import type { NodeType } from '@/gen/wormation/v1/flow_pb'

import { connectionAvailable, sameConnection } from './connections'
import { type EdgeData, graphEdge, port } from './convert'
import type { Tile, Wire } from './frames'
import { LINK_IN, LINK_OUT, MAIN, inputPorts, type Config } from './schema'

export type LinkRole = 'out' | 'in'
type Kinds = (id: string) => string | undefined

export function linkRole(kind: string | undefined): LinkRole | undefined {
  return kind === LINK_OUT ? 'out' : kind === LINK_IN ? 'in' : undefined
}

export function isLink(edge: Pick<Edge, 'source' | 'target'>, kind: Kinds) {
  return kind(edge.source) === LINK_OUT && kind(edge.target) === LINK_IN
}

/** A Link Out leads only to Link Ins, and a Link In follows only Link Outs. */
export function linkAllowed(edge: Connection | Edge, kind: Kinds) {
  const out = kind(edge.source) === LINK_OUT
  return out === (kind(edge.target) === LINK_IN) && (!out || port(edge.sourceHandle) === MAIN)
}

/** IDs at the other end of each pairing, in edge order. */
export function linkPeers(id: string, role: LinkRole, edges: readonly Edge[]) {
  return role === 'out'
    ? edges.filter(e => e.source === id).map(e => e.target)
    : edges.filter(e => e.target === id).map(e => e.source)
}

/** The same wording as the server, so a paused autosave and a rejected save read alike. */
export function unpairedLinks(nodes: readonly Tile[], edges: readonly Edge[]) {
  const sources = new Set(edges.map(e => e.source))
  const targets = new Set(edges.map(e => e.target))
  const problems = new Map<string, string>()
  for (const { id, data } of nodes) {
    const role = linkRole(data.type)
    if (role === 'out' && !sources.has(id)) problems.set(id, `Link Out \`${id}\` needs at least one Link In destination.`)
    if (role === 'in' && !targets.has(id)) problems.set(id, `Link In \`${id}\` needs at least one Link Out source.`)
  }
  return problems
}

export function linkEdge(id: string, role: LinkRole, peer: string): Wire {
  return role === 'out' ? graphEdge(id, MAIN, peer, MAIN) : graphEdge(peer, MAIN, id, MAIN)
}

/** Keep pairings that stay in place, since a Link In combines its sources in edge order. */
export function withPeers(id: string, role: LinkRole, peers: readonly string[], edges: readonly Wire[], kind: Kinds): Wire[] {
  const current = linkPeers(id, role, edges)
  const kept = edges.filter(e => !isLink(e, kind) || (role === 'out'
    ? e.source !== id || peers.includes(e.target)
    : e.target !== id || peers.includes(e.source)))
  return [...kept, ...peers.filter(peer => !current.includes(peer)).map(peer => linkEdge(id, role, peer))]
}

/** True if following the edges from `from` reaches `to`. */
export function leadsTo(from: string, to: string, edges: readonly Edge[]) {
  const seen = new Set([from])
  for (const id of seen) {
    if (id === to) return true
    for (const edge of edges) if (edge.source === id) seen.add(edge.target)
  }
  return false
}

/** Replace a wire with a pair at its position in the edge list. */
export function linkWire(
  edges: readonly Wire[], edge: Wire, ids: { out: string; in: string },
  sourceOutputs: readonly string[], targetType: NodeType | undefined, targetConfig: Config | undefined, kind: Kinds,
): Edge<EdgeData>[] | undefined {
  if (!targetType || targetType.trigger || linkRole(kind(edge.source)) === 'out' || linkRole(kind(edge.target)) === 'in'
    || !sourceOutputs.includes(port(edge.sourceHandle)) || !inputPorts(targetType, targetConfig).includes(port(edge.targetHandle))
    || !edges.some(e => sameConnection(e, edge))) return
  const outgoing = graphEdge(ids.in, MAIN, edge.target, edge.targetHandle)
  if (!connectionAvailable(outgoing, edges.filter(e => e.id !== edge.id))) return
  const replacement = [graphEdge(edge.source, edge.sourceHandle, ids.out, MAIN), linkEdge(ids.out, 'out', ids.in), outgoing]
  return edges.flatMap(e => e.id === edge.id ? replacement : [e])
}
