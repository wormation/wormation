import type { SystemRoute } from './dataFlowMap'

// Cards are 256px wide. Leave space between ranks for arrowheads and
// between components for routes that skip a rank.
const spacing = 358
const row = 116

export function systemLayout(keys: string[], routes: SystemRoute[]) {
  const adjacent = new Map<string, Set<string>>()
  const outgoing = new Map<string, Set<string>>()
  const incoming = new Map<string, number>()
  for (const id of keys) {
    adjacent.set(id, new Set())
    outgoing.set(id, new Set())
    incoming.set(id, 0)
  }
  for (const route of routes) {
    const a = route.from.systemKey
    const b = route.to.systemKey
    adjacent.get(a)?.add(b)
    adjacent.get(b)?.add(a)
    if (!outgoing.get(a)?.has(b)) {
      outgoing.get(a)?.add(b)
      incoming.set(b, (incoming.get(b) ?? 0) + 1)
    }
  }

  const seen = new Set<string>()
  const parts: { columns: string[][], width: number, height: number }[] = []
  for (const root of keys) {
    if (seen.has(root)) continue
    const members = new Set([root])
    for (const id of members) {
      seen.add(id)
      for (const neighbor of adjacent.get(id) ?? []) members.add(neighbor)
    }
    // Published flows are DAGs, but grouping shared systems can create
    // cycles. Break ties in discovery order and draw back edges reversed.
    const placed = new Map<string, number>()
    const queue = [...members].filter(id => !incoming.get(id))
    const depth = new Map<string, number>()
    const columns: string[][] = []
    let height = 0
    let index = 0
    const candidates = members.values()
    while (placed.size < members.size) {
      if (index === queue.length) {
        for (const fallback of candidates) {
          if (placed.has(fallback)) continue
          queue.push(fallback)
          break
        }
      }
      const id = queue[index++]
      let rank = depth.get(id) ?? 0
      // A backward edge in a cycle must also span at least one column.
      const occupied = new Set<number>()
      for (const neighbor of outgoing.get(id) ?? []) {
        const other = placed.get(neighbor)
        if (other !== undefined) occupied.add(other)
      }
      while (occupied.has(rank)) rank++
      placed.set(id, rank)
      const column = columns[rank] ??= []
      column.push(id)
      height = Math.max(height, column.length * row)
      for (const next of outgoing.get(id) ?? []) {
        if (placed.has(next)) continue
        depth.set(next, Math.max(depth.get(next) ?? 0, rank + 1))
        const count = (incoming.get(next) ?? 1) - 1
        incoming.set(next, count)
        if (!count) queue.push(next)
      }
    }
    parts.push({ columns, width: columns.length * spacing - 48, height })
  }

  // Pack short disconnected flows and lone systems alongside each other.
  const positions = new Map<string, { x: number, y: number, top: number }>()
  const area = parts.reduce((sum, p) => sum + p.width * p.height, 0)
  const limit = Math.sqrt(area * 1.8)
  let x = 0
  let top = 0
  let bottom = 0
  for (const part of parts.sort((a, b) => b.height - a.height || b.width - a.width)) {
    if (x && x + part.width > limit) {
      x = 0
      top = bottom
    }
    part.columns.forEach((column, rank) => {
      column.forEach((id, i) => positions.set(id, {
        x: x + rank * spacing, y: top + (part.height - column.length * row) / 2 + i * row, top,
      }))
    })
    x += part.width
    bottom = Math.max(bottom, top + part.height + (part.columns.length > 2 ? 40 : 0))
  }
  return positions
}
