import { port } from './convert'
import { ownsBody, type Tile, type Wire } from './frames'
import { MAIN } from './schema'

export type OutputOrder = {
  slots: number[]
  repeated: boolean
  rows: { id: string; label: string; ports: string[]; waits: boolean }[]
}

/** Source slots in execution priority order, across all output handles. */
export function outputOrder(source: Tile, edges: readonly Wire[], nodes: ReadonlyMap<string, Tile>,
  incoming: ReadonlyMap<string, readonly Wire[]>): OutputOrder | undefined {
  const slots: number[] = []
  for (let i = edges.length - 1; i >= 0; i--) {
    const edge = edges[i]
    if (edge.source !== source.id || (ownsBody(source.data.type) && edge.sourceHandle === 'body')) continue
    slots.push(i)
  }
  if (slots.length < 2) return

  const targets = new Map<string, string[]>()
  for (const index of slots) {
    const edge = edges[index]
    const ports = targets.get(edge.target) ?? []
    const from = port(edge.sourceHandle)
    const to = port(edge.targetHandle)
    ports.push(to === MAIN ? from : `${from} → ${to}`)
    targets.set(edge.target, ports)
  }
  const labels = new Set<string>()
  const duplicates = new Set<string>()
  const rows = Array.from(targets, ([id, ports]) => {
    const label = nodes.get(id)?.data.name?.trim() || id
    if (labels.has(label)) duplicates.add(label)
    labels.add(label)
    const waits = (incoming.get(id)?.length ?? 0) > ports.length
    return { id, label, ports: ports.length === 1 && ports[0] === MAIN ? [] : ports, waits }
  })
  for (const row of rows) {
    if (duplicates.has(row.label) && row.id !== row.label) row.label += ` (${row.id})`
  }
  return { slots, rows, repeated: slots.length !== rows.length }
}

/** Apply an exact permutation of the current list, keeping each input's item order. */
export function reorderOutputs(edges: readonly Wire[], order: OutputOrder, targets: readonly string[]) {
  if (order.repeated || targets.length !== order.slots.length) return
  const byTarget = new Map(order.slots.map(slot => [edges[slot].target, slot]))
  const indices = edges.map((_, i) => i)
  for (const [i, id] of targets.entries()) {
    const index = byTarget.get(id)
    if (index === undefined) return
    byTarget.delete(id)
    indices[order.slots[i]] = index
  }
  if (indices.every((index, i) => index === i)) return

  // Even an untouched edge may be crossed by a sibling moving to another slot.
  // Original indices must still increase within each (target, input port).
  const last = new Map<string, Map<string, number>>()
  for (const index of indices) {
    const edge = edges[index]
    const ports = last.get(edge.target) ?? new Map<string, number>()
    const input = port(edge.targetHandle)
    if ((ports.get(input) ?? -1) > index) {
      return { error: `Moving this branch would change the item order at ${edge.target} · ${input}.` }
    }
    ports.set(input, index)
    last.set(edge.target, ports)
  }
  return { edges: indices.map(index => edges[index]) }
}
