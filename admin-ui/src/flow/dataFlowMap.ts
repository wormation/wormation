import { MarkerType, type Edge, type Node } from '@xyflow/vue'
import type { DataFlowContact, DataFlowGraph, DataFlowPlugin, DataFlowStep, DataFlowWire } from '@/gen/wormation/v1/flow_pb'
import { systemLayout } from './systemLayout'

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
      routes: [...before.routes, ...flow.routes],
      steps: [...before.steps, ...flow.steps],
      wires: [...before.wires, ...flow.wires],
    } : flow)
  }
  return [...rows.values()]
}

// Filter existing pairs. Removing a system can never create a new pair.
export function filterOverview(flows: DataFlowGraph[], filters: {
  search: string, activeOnly: boolean, pluginsOnly: boolean, systemKey: string
}) {
  const term = filters.search.trim().toLowerCase()
  return flows.flatMap(flow => {
    if (filters.activeOnly && !flow.active) return []
    const matches = flow.name.toLowerCase().includes(term)
    if (matches && !filters.systemKey && !filters.pluginsOnly) return [flow]
    let contacts = flow.contacts.filter(c =>
      (!filters.pluginsOnly || c.plugin)
      && (matches || c.systemName.toLowerCase().includes(term) || c.plugin?.package.toLowerCase().includes(term)
        || (endpointHint(c) && stepContext(c).toLowerCase().includes(term))
        || c.connectionName.toLowerCase().includes(term) || (c.resourceKey && c.resourceName.toLowerCase().includes(term))
        || c.plugin?.exportName.toLowerCase().includes(term)))
    const keys = new Map(contacts.filter(routed).map(c => [c.nodeId, c.systemKey]))
    const neighbors = new Set<string>()
    const routes = flow.routes.filter(r => {
      const a = keys.get(r.fromNodeId)
      const b = keys.get(r.toNodeId)
      if (!a || !b || (filters.systemKey && a !== filters.systemKey && b !== filters.systemKey)) return false
      neighbors.add(r.fromNodeId)
      neighbors.add(r.toNodeId)
      return true
    })
    if (filters.systemKey) contacts = contacts.filter(c => c.systemKey === filters.systemKey || (routed(c) && neighbors.has(c.nodeId)))
    return contacts.length ? [{ ...flow, contacts, routes }] : []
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

export type SystemRoute = {
  id: string
  from: DataFlowContact
  to: DataFlowContact
  directed: boolean
  flows: Map<string, { flow: DataFlowGraph, pairs: { from: DataFlowContact, to: DataFlowContact }[] }>
}

export function systemRoutes(rows: DataFlowGraph[]) {
  const result = new Map<string, SystemRoute>()
  for (const flow of rows) {
    const contacts = new Map(flow.contacts.map(c => [`${c.role}:${c.nodeId}`, c]))
    for (const route of flow.routes) {
      const from = contacts.get(`${route.fromRole}:${route.fromNodeId}`)
      const to = contacts.get(`${route.toRole}:${route.toNodeId}`)
      if (!from || !to || from.systemKey === to.systemKey) continue
      const keys = [from.systemKey, to.systemKey]
      if (!route.directed) keys.sort()
      const id = `${route.directed ? 'route' : 'sequence'}:${keys.join(':')}`
      const group: SystemRoute = result.get(id) ?? { id, from, to, directed: route.directed, flows: new Map() }
      const use = group.flows.get(flow.id) ?? { flow, pairs: [] }
      use.pairs.push({ from, to })
      group.flows.set(flow.id, use)
      result.set(id, group)
    }
  }
  return [...result.values()]
}

const categories = ['database', 'mail', 'api', 'files', 'broker', 'server', 'ai', 'internal', 'plugin', 'system'] as const
export type SystemKind = typeof categories[number] | 'step' | 'flow'
export type Card = {
  title: string
  subtitle: string
  hint?: string
  kind: SystemKind
  service?: string
  focused?: boolean
  muted?: boolean
}
type Column = { id: string, data: Card }[]
export type Link = { id: string, source: string, target: string, text: string, role: string, reverse?: boolean, both?: boolean, description?: string, via?: number }

// Opposite directions share a lane but keep separate arrowheads.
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
  return { nodes, edges: drawLinks(pairs) }
}

export function drawLinks(pairs: Map<string, Link[]>) {
  const edges: Edge<{ bend: number, via?: number }>[] = []
  for (const pair of pairs.values()) {
    pair.forEach(({ source, target, text, id, role, reverse, both, description, via }, i) => {
      const color = role === 'wire' || role === 'unknown' ? 'var(--map-secondary)' : 'var(--map-accent)'
      const marker = role === 'unknown' ? undefined : { type: MarkerType.ArrowClosed, color, width: 18, height: 18 }
      const label = text.length > 25 ? `${text.slice(0, 24)}…` : text
      edges.push({
        id, type: 'map', source, target, label: label || undefined, ariaLabel: description ?? text,
        markerEnd: reverse && !both ? undefined : marker, markerStart: reverse || both ? marker : undefined,
        data: { bend: (i - (pair.length - 1) / 2) * 44, via },
        style: { stroke: color, strokeWidth: 2, strokeDasharray: role === 'unknown' ? '6 4' : undefined },
      })
    })
  }
  return edges
}

export function systemKind(c: DataFlowContact): SystemKind {
  if (c.plugin) return 'plugin'
  const known = categories.find(name => name === c.category)
  if (known) return known
  // Servers before 0.82 send no category.
  if (/^(PostgreSQL|MySQL|MariaDB|SQL Server|Oracle|Redis)\b/.test(c.systemName)) return 'database'
  if (/^(SMTP|IMAP)\b/.test(c.systemName)) return 'mail'
  if (/^(SFTP|FTP|S3)\b/.test(c.systemName)) return 'files'
  if (/^(MQTT|Kafka|RabbitMQ)\b/.test(c.systemName)) return 'broker'
  if (/^(https?:|HTTP|Webhook)/.test(c.systemName)) return 'api'
  return 'system'
}

export function serviceName(contact: DataFlowContact) {
  return contact.plugin?.package || contact.systemName.split(' · ')[0]
}

// Several nodes can reach one system. Name it after the saved connection or
// plugin rather than the bare origin.
export function preferred(a: DataFlowContact, b: DataFlowContact) {
  const rank = (c: DataFlowContact) => Number(!!c.plugin) * 2 + Number(!!c.connectionName)
  return rank(b) > rank(a) ? b : a
}

function routed(c: DataFlowContact) {
  return c.role !== 'dependency' && c.role !== 'tool'
}

// Only replace generic endpoint notices. Missing connections, unavailable
// plugins and other actionable problems stay visible on the card.
export function endpointHint(c: DataFlowContact) {
  if (c.status === 'Endpoint unspecified or hidden' || c.status === 'Dynamic or unavailable destination') return c.status
  return ''
}

function readableName(value: string) {
  return value.replace(/[._-]+/g, ' ').replace(/([a-z])([A-Z])/g, '$1 $2').trim()
    .replace(/^./, first => first.toUpperCase())
}

function stepContext(c: DataFlowContact) {
  const service = c.plugin?.package || c.systemName
  const version = c.plugin?.version
  const name = version && c.nodeName.endsWith(` · ${version}`)
    ? c.nodeName.slice(0, -version.length - 3).trim() : c.nodeName.trim()
  if (name && name !== c.nodeId && name.toLowerCase() !== readableName(service).toLowerCase()) return name
  const exported = c.plugin?.exportName
  if (exported && exported !== service) {
    return readableName(exported.startsWith(`${service}.`) ? exported.slice(service.length + 1) : exported)
  }
  // HTTP requests and their possible responses share one destination.
  return c.operation === 'Uses' || c.role === 'response' || c.role === 'request' ? '' : c.operation
}

function systemLabel(c: DataFlowContact, flow: string) {
  const hint = endpointHint(c)
  if (hint) {
    const title = c.plugin ? readableName(c.plugin.package || c.plugin.exportName) : c.systemName
    const subtitle = stepContext(c) || flow
    return { title, subtitle, name: [title, subtitle].filter(Boolean).join(' · '), hint, flow }
  }
  const suffix = ` · ${c.systemKey.slice(0, 6)}`
  const name = c.systemName.endsWith(suffix) ? c.systemName.slice(0, -suffix.length) : c.systemName
  const parts = name.split(' · ')
  const protocol = name.match(/^https?:\/\//)?.[0]
  const title = parts.length > 1 ? parts.slice(1).join(' · ') : name.slice(protocol?.length ?? 0)
  const subtitle = protocol?.slice(0, -3).toUpperCase() || (parts.length > 1 ? parts[0] : '')
  return { title, subtitle, name, hint, flow: '' }
}

export function systemLabels(groups: { system: DataFlowContact, flow: DataFlowGraph }[]) {
  const best = new Map<string, { system: DataFlowContact, flow: DataFlowGraph }>()
  for (const group of groups) {
    const current = best.get(group.system.systemKey)
    if (!current || preferred(current.system, group.system) !== current.system) best.set(group.system.systemKey, group)
  }
  const labels = new Map<string, ReturnType<typeof systemLabel>>()
  const counts = new Map<string, number>()
  for (const { system: c, flow } of best.values()) {
    const label = systemLabel(c, flow.name)
    labels.set(c.systemKey, label)
    counts.set(label.name, (counts.get(label.name) ?? 0) + 1)
  }
  // Only add the flow to ambiguous step labels. Keep stable identifiers for
  // real connections with identical names, never treat a step as an account.
  const repeated = new Map<string, number>()
  for (const [id, label] of labels) {
    if (counts.get(label.name) === 1) continue
    const extra = label.hint ? label.flow : id.slice(0, 6)
    if (extra && extra !== label.subtitle) {
      label.name += ` · ${extra}`
      label.subtitle = [label.subtitle, extra].filter(Boolean).join(' · ')
    }
    if (!label.hint) continue
    const index = (repeated.get(label.name) ?? 0) + 1
    repeated.set(label.name, index)
    if (index > 1) {
      label.name += ` #${index}`
      label.subtitle = `#${index} ${label.subtitle}`
    }
  }
  return labels
}

export function overview(groups: Connection[], routes: SystemRoute[], focus = '', labels = systemLabels(groups)) {
  const systems = new Map<string, { contact: DataFlowContact, flows: Set<string>, active: boolean }>()
  for (const { system, flow } of groups) {
    if (system.role === 'dependency') continue
    const current = systems.get(system.systemKey)
    const entry = current ?? { contact: system, flows: new Set<string>(), active: false }
    entry.contact = preferred(entry.contact, system)
    entry.flows.add(flow.id)
    entry.active ||= flow.active
    systems.set(system.systemKey, entry)
  }
  const positions = systemLayout([...systems.keys()], routes.map(r => ({ from: r.from.systemKey, to: r.to.systemKey })))
  const nodes: Node<Card>[] = []
  for (const [id, { x, y }] of positions) {
    const item = systems.get(id)
    if (!item) continue
    const { contact, flows, active } = item
    const display = labels.get(id)
    if (!display) continue
    const { title } = display
    const hint = [display.flow && !display.subtitle.includes(display.flow) ? display.flow : '', display.hint].filter(Boolean).join(' · ')
    const count = `${flows.size} ${flows.size === 1 ? 'flow' : 'flows'}`
    const subtitle = hint ? display.subtitle : [display.subtitle, contact.status || count].filter(Boolean).join(' · ')
    nodes.push({
      id, type: 'map', position: { x, y },
      ariaLabel: [title, subtitle, hint, active ? '' : 'Inactive'].filter(Boolean).join(', '),
      data: { title, subtitle, hint, kind: systemKind(contact), service: serviceName(contact), muted: !active, focused: id === focus },
    })
  }
  const pairs = new Map<string, Link[]>()
  for (const r of routes) {
    const a = positions.get(r.from.systemKey)
    const b = positions.get(r.to.systemKey)
    if (!a || !b) continue
    const reverse = a.x > b.x
    const source = reverse ? r.to.systemKey : r.from.systemKey
    const target = reverse ? r.from.systemKey : r.to.systemKey
    const key = `${source}:${target}`
    const pair = pairs.get(key) ?? []
    pair.push({
      source, target, reverse, id: r.id, role: r.directed ? 'route' : 'unknown', text: '',
      description: `${labels.get(r.from.systemKey)?.name ?? r.from.systemName} ${r.directed ? 'to' : 'and'} ${labels.get(r.to.systemKey)?.name ?? r.to.systemName}`,
      via: Math.abs(a.x - b.x) > 400 ? a.top - 20 : undefined,
    })
    pairs.set(key, pair)
  }
  return { nodes, edges: drawLinks(pairs) }
}

export function ports(wire: DataFlowWire) {
  return `${wire.fromPort} → ${wire.toPort}`
}

// Show steps is the full published DAG, including disconnected steps.
export function detail(flow: DataFlowGraph) {
  const byId = new Map(flow.steps.map(s => [s.id, s]))
  const incoming = new Map<string, number>()
  const outgoing = new Map<string, DataFlowWire[]>()
  const external = new Map(flow.contacts.filter(c => c.role !== 'tool').map(c => [c.nodeId, c]))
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
  for (const step of queue) {
    for (const wire of outgoing.get(step.id) ?? []) {
      const next = byId.get(wire.to)
      if (!next) continue
      depth.set(next.id, Math.max(depth.get(next.id) ?? 0, (depth.get(step.id) ?? 0) + 1))
      const count = (remaining.get(next.id) ?? 1) - 1
      remaining.set(next.id, count)
      if (count === 0) queue.push(next)
    }
  }
  const columns: Column[] = []
  for (const step of flow.steps) {
    const id = step.id
    const system = external.get(id)
    const column = columns[depth.get(id) ?? 0] ??= []
    column.push({ id, data: {
      title: step.name,
      subtitle: step.plugin ? stepLabel(step) : step.warning || (!step.reachable ? 'Unreachable' : step.disabled ? 'Bypassed' : system?.systemName || step.kind),
      kind: step.plugin ? 'plugin' : system ? systemKind(system) : 'step',
      muted: !step.reachable || step.disabled,
    } })
  }
  const links: Link[] = []
  for (const { wire, index } of wires) {
    const source = wire.from
    const target = wire.to
    if (source !== target) links.push({ id: `wire:${index}`, source, target, role: 'wire', text: ports(wire) })
  }
  return canvas(columns, links)
}
