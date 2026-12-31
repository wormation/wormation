import { clone, create } from '@bufbuild/protobuf'

import { type Flow, FlowEdgeSchema, FlowNodeSchema } from '@/gen/wormation/v1/flow_pb'
import { nextNodeId } from './convert'
import { absolute, type Tile, type Wire } from './frames'

export type IdChange = { from: string; to: string }

/** Undo snapshots are small, isolated drafts; redo is dropped on a new edit. */
export class EditorHistory {
  private entries: { snapshot: string; renamed?: IdChange }[] = []
  private cursor = -1

  reset() {
    this.entries = []
    this.cursor = -1
  }

  get canUndo() { return this.cursor > 0 }
  get canRedo() { return this.cursor + 1 < this.entries.length }

  /** `renamed` is the node ID change this edit made. Editor state outside the draft follows it. */
  record(snapshot: string, renamed?: IdChange) {
    if (this.entries[this.cursor]?.snapshot === snapshot) return
    this.entries = [...this.entries.slice(0, this.cursor + 1), { snapshot, renamed }].slice(-50)
    this.cursor = this.entries.length - 1
  }

  /** The ID change the next undo or redo makes. */
  idChange(direction: 'undo' | 'redo'): IdChange | undefined {
    if (direction === 'redo') return this.entries[this.cursor + 1]?.renamed
    const renamed = this.entries[this.cursor]?.renamed
    return renamed && { from: renamed.to, to: renamed.from }
  }

  undo() {
    if (this.canUndo) return this.entries[--this.cursor]?.snapshot
  }

  redo() {
    if (this.canRedo) return this.entries[++this.cursor]?.snapshot
  }
}

export function connectedOnSide(anchor: Tile, nodes: Map<string, Tile>, edges: readonly Wire[], side: 'left' | 'right') {
  const neighbors = new Map<string, string[]>()
  for (const { source, target } of edges) {
    const from = side === 'right' ? source : target
    const to = side === 'right' ? target : source
    if (!neighbors.has(from)) neighbors.set(from, [])
    neighbors.get(from)?.push(to)
  }

  // Follow the whole path even if it bends back across the anchor.
  const reachable = new Set([anchor.id])
  const selected = new Set([anchor.id])
  const anchorX = absolute(anchor, nodes).x
  for (const id of reachable) {
    for (const next of neighbors.get(id) ?? []) reachable.add(next)
    const node = nodes.get(id)
    if (!node || node.hidden) continue
    const x = absolute(node, nodes).x
    if (side === 'right' ? x > anchorX : x < anchorX) selected.add(id)
  }
  return selected
}

export function copyGraph(graph: Flow, selected: Set<string>) {
  return {
    nodes: graph.nodes.filter((node) => selected.has(node.id)),
    edges: graph.edges.filter((edge) => selected.has(edge.from) && selected.has(edge.to)),
  }
}

export function preservesTrigger(triggerIds: readonly string[], deletedIds: readonly string[]) {
  const deleted = new Set(deletedIds)
  return triggerIds.length === 0 || triggerIds.some((id) => !deleted.has(id))
}

export function duplicateGraph(graph: Pick<Flow, 'nodes' | 'edges'>, taken: Iterable<string>) {
  const used = new Set(taken)
  const ids = new Map<string, string>()
  for (const node of graph.nodes) {
    if (ids.has(node.id) || !node.id || !node.type) throw new Error('Invalid clipboard node')
    const id = nextNodeId(node.type, used)
    used.add(id)
    ids.set(node.id, id)
  }
  const nodes = graph.nodes.map((node) => {
    const copy = clone(FlowNodeSchema, node)
    copy.id = ids.get(node.id) ?? node.id
    copy.x += 36
    copy.y += 36
    // Rewrite literal node references inside copied config only when the target is also copied.
    if (copy.configJson) {
      const config: unknown = JSON.parse(copy.configJson)
      if (copy.type === 'core.loop' && copy.behaviorVersion === 2 && config && typeof config === 'object'
        && 'mode' in config && config.mode === 'pagination' && 'source' in config && typeof config.source === 'string') {
        const source = ids.get(config.source)
        if (!source) throw new Error('Copy the pagination source together with its loop.')
        config.source = source
      }
      if (copy.type === 'core.group' && config && typeof config === 'object' && 'members' in config && Array.isArray(config.members)) {
        config.members = config.members.flatMap((id: unknown) => typeof id === 'string' && ids.has(id) ? [ids.get(id)] : [])
      }
      copy.configJson = JSON.stringify(config, (_, value: unknown) =>
        typeof value === 'string'
          ? value.replace(/\$\(([\"'])([\w-]+)\1\)/g, (original: string, _: string, old: string) =>
            ids.has(old) ? `$('${ids.get(old)}')` : original,
          )
          : value,
      )
    }
    return copy
  })
  const edges = graph.edges.flatMap((edge) => {
    const from = ids.get(edge.from)
    const to = ids.get(edge.to)
    return from && to ? [create(FlowEdgeSchema, { ...edge, from, to })] : []
  })
  return { nodes, edges }
}

export const layouts = [
  { axis: 'x', label: 'Left to right' },
  { axis: 'y', label: 'Top to bottom' },
] as const
export type LayoutAxis = typeof layouts[number]['axis']

export function layoutGraph(
  graph: Pick<Flow, 'nodes' | 'edges'>,
  axis: LayoutAxis = 'x',
  measure: (id: string) => { width?: number; height?: number } | undefined = () => undefined,
) {
  const steps = graph.nodes.filter(node => node.type !== 'core.note')
  if (steps.length < 2) return graph.nodes
  const degree = new Map(steps.map((node) => [node.id, 0]))
  const children = new Map<string, string[]>()
  const depth = new Map<string, number>()
  for (const edge of graph.edges) {
    if (!degree.has(edge.from) || !degree.has(edge.to)) continue
    degree.set(edge.to, (degree.get(edge.to) ?? 0) + 1)
    const siblings = children.get(edge.from) ?? []
    siblings.push(edge.to)
    children.set(edge.from, siblings)
  }
  const ready = steps.filter((node) => degree.get(node.id) === 0).map((node) => node.id)
  for (const id of ready) {
    for (const child of children.get(id) ?? []) {
      depth.set(child, Math.max(depth.get(child) ?? 0, (depth.get(id) ?? 0) + 1))
      const count = (degree.get(child) ?? 1) - 1
      degree.set(child, count)
      if (count === 0) ready.push(child)
    }
  }
  // Populate ranks in draft order, independent of edge traversal order.
  const levels: (typeof steps)[] = []
  for (const node of steps) {
    const rank = depth.get(node.id) ?? 0
    ;(levels[rank] ??= []).push(node)
  }
  const positions = new Map<string, { x: number; y: number }>()
  let start = 60
  for (const level of levels) {
    let cross = 60
    let extent = 0
    for (const node of level) {
      const size = measure(node.id)
      const width = Math.ceil(size?.width || 108)
      const height = Math.ceil(size?.height || 150)
      positions.set(node.id, axis === 'x' ? { x: start, y: cross } : { x: cross, y: start })
      cross += (axis === 'x' ? height : width) + 72
      extent = Math.max(extent, axis === 'x' ? width : height)
    }
    start += extent + 144
  }
  return graph.nodes.map((node) => {
    const position = positions.get(node.id)
    return position ? create(FlowNodeSchema, { ...node, ...position }) : node
  })
}
