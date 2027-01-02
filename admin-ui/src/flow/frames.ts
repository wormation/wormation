import type { Edge, Node } from '@xyflow/vue'
import type { EdgeData, NodeData } from './convert'

export const LOOP = 'core.loop'
export const CACHE = 'core.cache'
export const ownsBody = (kind: string) => kind === LOOP || kind === CACHE
export const GROUP = 'core.group'
export type Tile = Node<NodeData>
export type Wire = Edge<EdgeData>

// Keep the connector row above the caption and iteration footer.
export const LOOP_AXIS_OFFSET = 24
function connectorY(tile: Tile) {
  if (!ownsBody(tile.data.type)) return 44
  return (tile.height ?? 0) / 2 - (tile.data.config.collapsed ? 0 : LOOP_AXIS_OFFSET)
}

function frameSize(value: unknown, minimum: number) {
  return typeof value === 'number' && Number.isFinite(value)
    ? Math.max(minimum, Math.min(10000, Math.round(value))) : minimum
}

export function members(node: Tile) {
  const ids = node.data.config.members
  return Array.isArray(ids) ? ids.filter((id): id is string => typeof id === 'string') : []
}

export function absolute(node: Tile, byId: Map<string, Tile>) {
  let { x, y } = node.position
  let parent = node.parentId
  for (let depth = 0; parent && depth < byId.size; depth++) {
    const frame = byId.get(parent)
    if (!frame) break
    x += frame.position.x
    y += frame.position.y
    parent = frame.parentId
  }
  return { x, y }
}

export function descendants(nodes: Tile[], ids: Set<string>) {
  const result = new Set(ids)
  // Vue Flow requires parents before children.
  for (const n of nodes) if (n.parentId && result.has(n.parentId)) result.add(n.id)
  return result
}

export function steps(id: string, edges: Wire[]) {
  const result: string[] = []
  let edge = edges.find(e => e.source === id && e.sourceHandle === 'body')
  while (edge && !result.includes(edge.target) && edge.target !== id) {
    const next = edge.target
    result.push(next)
    edge = edges.find(e => e.source === next && e.sourceHandle === 'main')
  }
  return result
}

/** Project persisted absolute positions and body edges into Vue Flow parents.
 * Loop rows are sized inside out. Visual groups keep their freeform spacing. */
export function arrangeFrames(nodes: Tile[], edges: Wire[]) {
  const byId = new Map(nodes.map(n => [n.id, n]))
  const order = new Map<string, number>()
  for (const n of [...nodes].sort((a, b) => (a.data.definitionIndex ?? Infinity) - (b.data.definitionIndex ?? Infinity))) {
    order.set(n.id, order.size)
  }
  const parent = new Map<string, string>()
  const children = new Map<string, string[]>()
  const frames = nodes.filter(n => ownsBody(n.data.type) || n.data.type === GROUP)
  for (const frame of [...frames.filter(n => ownsBody(n.data.type)), ...frames.filter(n => n.data.type === GROUP)]) {
    const ids = ownsBody(frame.data.type) ? steps(frame.id, edges) : members(frame)
    const owned: string[] = []
    for (const id of ids) {
      if (parent.has(id) || !byId.has(id) || byId.get(id)?.data.type === GROUP) continue
      let ancestor: string | undefined = frame.id
      while (ancestor && ancestor !== id) ancestor = parent.get(ancestor)
      if (ancestor) continue
      owned.push(id)
      parent.set(id, frame.id)
    }
    children.set(frame.id, owned)
  }
  const projected: Tile[] = []
  const visit = (n: Tile, hide: boolean, depth: number) => {
    const ids = children.get(n.id)
    const parentId = parent.get(n.id)
    const tile: Tile = { ...n, data: { ...n.data, definitionIndex: order.get(n.id) }, parentId, hidden: hide, position: absolute(n, byId) }
    projected.push(tile)
    if (!ids) return tile
    const collapsed = n.data.config.collapsed === true
    const row = ids.flatMap(id => {
      const child = byId.get(id)
      return child ? [visit(child, hide || collapsed, depth + 1)] : []
    })
    const loop = ownsBody(n.data.type)
    const above = Math.max(44, ...row.map(connectorY))
    const below = Math.max(114, ...row.map(t => (t.height ?? 158) - connectorY(t)))
    const minHeight = 2 * Math.max(76 + above + LOOP_AXIS_OFFSET, below + 52 - LOOP_AXIS_OFFSET)
    const expandedHeight = frameSize(n.data.config.height, minHeight)
    if (loop) tile.height = collapsed ? 64 : expandedHeight
    let x = 64
    let bottom = 200
    for (const child of row) {
      if (loop) {
        child.position = { x, y: expandedHeight / 2 - LOOP_AXIS_OFFSET - connectorY(child) }
        x += (child.width ?? 110) + 72
      } else {
        child.position = { x: Math.max(22, child.position.x - tile.position.x), y: Math.max(58, child.position.y - tile.position.y) }
        x = Math.max(x, child.position.x + (child.width ?? 110) + 36)
        bottom = Math.max(bottom, child.position.y + (child.height ?? 110) + 32)
      }
    }
    const minWidth = Math.max(368, x + (loop ? 54 : 0))
    if (loop) tile.data.frameMinimum = { width: minWidth, height: minHeight }
    tile.width = collapsed ? 312 : loop ? frameSize(n.data.config.width, minWidth) : minWidth
    if (!loop) tile.height = collapsed ? 64 : bottom
    tile.dragHandle = '.frame-heading'
    tile.zIndex = depth
    return tile
  }
  for (const n of nodes) if (!parent.has(n.id)) visit(n, false, 0)
  // Vue Flow already hides edges incident to a hidden node.
  return { nodes: projected, edges }
}
