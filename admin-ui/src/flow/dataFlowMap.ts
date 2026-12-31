import { MarkerType, type Edge, type Node } from '@xyflow/vue'
import type { DataFlowContact, DataFlowGraph, DataFlowPlugin, DataFlowStep, DataFlowWire } from '@/gen/wormation/v1/flow_pb'

export function pluginLabel(plugin: DataFlowPlugin) {
  const version = plugin.source === 'development' ? 'Development link' : plugin.source === 'directory' ? 'Server directory' : plugin.version
  return [plugin.exportName, version, plugin.status === 'available' ? '' : plugin.status].filter(Boolean).join(' · ')
}

export function stepLabel(step: DataFlowStep) {
  if (!step.plugin) return step.kind
  return ['Plugin', step.plugin.package, pluginLabel(step.plugin)].filter(Boolean).join(' · ')
}

export type Connection = {
  id: string
  flow: DataFlowGraph
  system: DataFlowContact
  contacts: DataFlowContact[]
  pluginLabels: string[]
  operation: string
  count: number
  incoming: boolean
}

export function mergeGraphs(previous: DataFlowGraph[], page: DataFlowGraph[]) {
  const rows = new Map(previous.map(flow => [flow.id, flow]))
  for (const flow of page) {
    const before = rows.get(flow.id)
    if (before && before.version !== flow.version) throw new Error('Published flow changed. Refresh the map.')
    rows.set(flow.id, before ? {
      ...flow,
      contacts: [...before.contacts, ...flow.contacts],
      steps: [...before.steps, ...flow.steps],
      wires: [...before.wires, ...flow.wires],
    } : flow)
  }
  return [...rows.values()]
}

// Filter only the public fields in the current user's projection. Retain all
// contacts of a matching flow so the search doesn't hide its other endpoints.
export function filterOverview(flows: DataFlowGraph[], filters: {
  search: string, activeOnly: boolean, pluginsOnly: boolean, systemKey: string
}) {
  const term = filters.search.trim().toLowerCase()
  return flows.flatMap(flow => {
    if (filters.activeOnly && !flow.active) return []
    const matches = flow.name.toLowerCase().includes(term)
    if (matches && !filters.systemKey && !filters.pluginsOnly) return [flow]
    const contacts = flow.contacts.filter(c =>
      (!filters.pluginsOnly || c.plugin) && (!filters.systemKey || c.systemKey === filters.systemKey)
      && (matches || c.systemName.toLowerCase().includes(term) || c.plugin?.package.toLowerCase().includes(term)
        || c.plugin?.exportName.toLowerCase().includes(term)))
    return contacts.length || flow.warning ? [{ ...flow, contacts }] : []
  })
}

export function connections(flows: DataFlowGraph[]) {
  const groups = new Map<string, Connection>()
  for (const flow of flows) {
    for (const system of flow.contacts) {
      const { role, systemKey } = system
      // The same target can be both an error handler and a normal call.
      const id = `${flow.id}:${systemKey}:${role}${role === 'dependency' ? `:${system.operation}` : ''}`
      const group: Connection = groups.get(id) ?? {
        id, flow, system, contacts: [], pluginLabels: [], count: 0, operation: '',
        incoming: ['read', 'event', 'response'].includes(role),
      }
      group.contacts.push(system)
      groups.set(id, group)
    }
  }
  for (const group of groups.values()) {
    group.count = new Set(group.contacts.map(c => c.nodeId)).size
    group.operation = [...new Set(group.contacts.map(c => c.operation))].join(', ')
    group.pluginLabels = [...new Set(group.contacts.flatMap(c => c.plugin ? [pluginLabel(c.plugin)] : []))]
  }
  return [...groups.values()]
}

type Card = {
  title: string
  subtitle: string
  kind: 'flow' | 'system' | 'step' | 'group' | 'dependency' | 'plugin'
  muted?: boolean
}
type Column = { id: string, data: Card }[]
type Link = { id: string, source: string, target: string, text: string, role: string, reverse?: boolean }

// Only bend parallel edges. A request/response pair must keep two separate arrowheads.
function canvas(columns: Column[], links: Link[]) {
  const nodes: Node<Card>[] = []
  for (const [x, column] of columns.entries()) {
    column.forEach(({ id, data }, y) => nodes.push({
      id, type: 'map', data, ariaLabel: `${data.title}, ${data.subtitle}`,
      position: { x: x * 442, y: (y - (column.length - 1) / 2) * 132 },
    }))
  }
  const pairs = new Map<string, Link[]>()
  for (const link of links) {
    const key = JSON.stringify([link.source, link.target])
    const pair = pairs.get(key) ?? []
    pair.push(link)
    pairs.set(key, pair)
  }
  const edges: Edge<{ bend: number }>[] = []
  for (const pair of pairs.values()) {
    pair.forEach(({ source, target, text, id, role, reverse }, i) => {
      const color = role === 'wire' || role === 'unknown' ? 'var(--map-secondary)' : 'var(--map-accent)'
      const marker = role === 'unknown' ? undefined : { type: MarkerType.ArrowClosed, color, width: 18, height: 18 }
      const label = text.length > 25 ? `${text.slice(0, 24)}…` : text
      edges.push({
        id, type: 'map', source, target, label, ariaLabel: text,
        markerEnd: reverse ? undefined : marker, markerStart: reverse ? marker : undefined,
        data: { bend: (i - (pair.length - 1) / 2) * 44 },
        style: { stroke: color, strokeWidth: 1.8, strokeDasharray: role === 'dependency' ? '6 4' : undefined },
      })
    })
  }
  return { nodes, edges }
}

export function overview(flows: DataFlowGraph[], groups: Connection[]) {
  // Lay out connected components independently. A tenant with many small
  // flows otherwise becomes one very tall, mostly empty strip.
  const uses = new Map<string, Connection[]>()
  for (const group of groups) {
    for (const id of [group.flow.id, group.system.systemKey]) {
      const entries = uses.get(id) ?? []
      entries.push(group)
      uses.set(id, entries)
    }
  }
  const seen = new Set<string>()
  const parts: ReturnType<typeof component>[] = []
  for (const flow of flows) {
    if (!uses.has(flow.id) || seen.has(flow.id)) continue
    const ids = new Set([flow.id])
    const members = new Set<Connection>()
    for (const id of ids) {
      seen.add(id)
      for (const group of uses.get(id) ?? []) {
        members.add(group)
        ids.add(group.flow.id)
        ids.add(group.system.systemKey)
      }
    }
    parts.push(component([...members]))
  }
  const result: ReturnType<typeof canvas> = { nodes: [], edges: [] }
  let laneWidth = 0
  const heights = parts.map(part => {
    let height = 0
    let left = Infinity
    let right = 0
    for (const node of part.nodes) {
      height = Math.max(height, Math.abs(node.position.y))
      left = Math.min(left, node.position.x)
      right = Math.max(right, node.position.x)
    }
    for (const node of part.nodes) node.position.x -= left
    laneWidth = Math.max(laneWidth, right - left + 384)
    return height * 2 + 136
  })
  const total = heights.reduce((sum, h) => sum + h, 0)
  const columns = Math.max(1, Math.round(Math.sqrt(total / 660)))
  const bottom = Array<number>(columns).fill(0)
  parts.forEach((part, i) => {
    const col = bottom.indexOf(Math.min(...bottom))
    const offset = bottom[col] + heights[i] / 2
    for (const node of part.nodes) {
      node.position.x += col * laneWidth
      node.position.y += offset
      result.nodes.push(node)
    }
    for (const edge of part.edges) result.edges.push(edge)
    bottom[col] += heights[i]
  })
  return result
}

function component(groups: Connection[]) {
  const left: Column = []
  const right: Column = []
  const middle: Column = []
  const systems = new Map<string, boolean>()
  // A shared connection can serve several exports and installed versions.
  const plugins = new Map<string, Set<string>>()
  const contributors = new Map<string, Set<string>>()
  for (const g of groups) {
    const ids = contributors.get(g.system.systemKey) ?? new Set<string>()
    ids.add(g.flow.id)
    contributors.set(g.system.systemKey, ids)
    if (!g.pluginLabels.length) continue
    const labels = plugins.get(g.system.systemKey) ?? new Set<string>()
    for (const label of g.pluginLabels) labels.add(label)
    plugins.set(g.system.systemKey, labels)
  }
  const links: Link[] = []
  const connected = new Map(groups.map(g => [g.flow.id, g.flow]))
  for (const flow of connected.values()) {
    middle.push({
      id: flow.id, data: {
        kind: 'flow', title: flow.name, muted: !flow.active,
        subtitle: `Flow v${flow.version}${flow.active ? '' : ' · Inactive'}`,
      },
    })
  }
  for (const g of groups) {
    const { systemKey, systemName, role } = g.system
    const onLeft = systems.get(systemKey) ?? g.incoming
    if (!systems.has(systemKey)) {
      const dependency = role === 'dependency'
      const column = onLeft ? left : right
      const count = contributors.get(systemKey)?.size ?? 0
      const suffix = ` · ${systemKey.slice(0, 6)}`
      const connection = systemName.endsWith(suffix)
      const context = [...(plugins.get(systemKey) ?? [])].join(', ') || g.system.status
        || (dependency ? 'Dependency' : count > 1 ? `Shared by ${count} flows` : 'System')
      column.push({ id: systemKey, data: {
        kind: dependency ? 'dependency' : g.system.plugin ? 'plugin' : 'system',
        title: connection ? systemName.slice(0, -suffix.length) : systemName,
        subtitle: connection ? `${context}${suffix}` : context,
      } })
      systems.set(systemKey, onLeft)
    }
    links.push({
      id: g.id, role, source: onLeft ? systemKey : g.flow.id, target: onLeft ? g.flow.id : systemKey,
      reverse: onLeft !== g.incoming, text: g.count > 1 ? `${g.operation} × ${g.count}` : g.operation,
    })
  }
  return canvas([left, middle, right], links)
}

export function ports(wire: DataFlowWire) {
  return `${wire.fromPort} → ${wire.toPort}`
}

// Layer the actual DAG. Only coalesce adjacent, internal, one-in/one-out
// steps. Neither trigger paths nor loop bodies gain synthetic edges.
export function detail(flow: DataFlowGraph, expanded: boolean) {
  const byId = new Map(flow.steps.map(s => [s.id, s]))
  const incoming = new Map<string, number>()
  const outgoing = new Map<string, DataFlowWire[]>()
  const external = new Map(flow.contacts.map(c => [c.nodeId, c]))
  const wires = flow.wires.map((wire, index) => ({ wire, index }))
    .filter(({ wire }) => byId.has(wire.from) && byId.has(wire.to))
  for (const { wire } of wires) {
    incoming.set(wire.to, (incoming.get(wire.to) ?? 0) + 1)
    const next = outgoing.get(wire.from) ?? []
    next.push(wire)
    outgoing.set(wire.from, next)
  }
  const remaining = new Map(incoming)
  const queue = flow.steps.filter(step => !incoming.has(step.id))
  const depth = new Map<string, number>()
  const group = new Map<string, string>()
  const members = new Map<string, DataFlowStep[]>()
  function internal(step: DataFlowStep) {
    return !expanded && !step.plugin && !step.trigger && !step.disabled && !step.warning && step.kind !== 'core.loop'
      && !external.has(step.id) && incoming.get(step.id) === 1 && outgoing.get(step.id)?.length === 1
  }
  for (const step of queue) {
    const id = group.get(step.id) ?? step.id
    const chain = members.get(id) ?? []
    chain.push(step)
    members.set(id, chain)
    for (const wire of outgoing.get(step.id) ?? []) {
      const next = byId.get(wire.to)
      if (!next) continue
      if (internal(step) && internal(next) && wire.fromPort === 'main' && wire.toPort === 'main') {
        group.set(next.id, id)
      } else {
        depth.set(next.id, Math.max(depth.get(next.id) ?? 0, (depth.get(id) ?? 0) + 1))
      }
      const count = (remaining.get(next.id) ?? 1) - 1
      remaining.set(next.id, count)
      if (count === 0) queue.push(next)
    }
  }
  const columns: Column[] = []
  for (const [id, chain] of members) {
    const step = chain[0]
    const system = external.get(id)
    const collapsed = chain.length > 1
    const column = columns[depth.get(id) ?? 0] ??= []
    column.push({ id, data: {
      title: collapsed ? `${chain.length} steps` : step.name,
      subtitle: collapsed ? 'Expand steps' : step.plugin ? stepLabel(step) : step.warning || (!step.reachable ? 'Unreachable' : step.disabled ? 'Bypassed' : system?.systemName || step.kind),
      kind: collapsed ? 'group' : step.plugin ? 'plugin' : system ? 'system' : 'step',
      muted: !step.reachable || step.disabled,
    } })
  }
  const links: Link[] = []
  for (const { wire, index } of wires) {
    const source = group.get(wire.from) ?? wire.from
    const target = group.get(wire.to) ?? wire.to
    if (source !== target) links.push({ id: `wire:${index}`, source, target, role: 'wire', text: ports(wire) })
  }
  return canvas(columns, links)
}
