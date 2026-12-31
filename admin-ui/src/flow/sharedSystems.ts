import type { Node } from '@xyflow/vue'
import type { DataFlowContact, DataFlowGraph } from '@/gen/wormation/v1/flow_pb'
import { drawLinks, preferred, serviceName, systemKind, systemLabels, type Card, type Link } from './dataFlowMap'
import { systemLayout } from './systemLayout'

export type Direction = 'read' | 'write' | 'request' | 'other'
export type SharedUse = { flow: DataFlowGraph, contact: DataFlowContact, direction: Direction }
export type SharedResource = {
  /** Empty if the resource is not known. Such uses never count as equal. */
  key: string
  name: string
  kind: string
  uses: SharedUse[]
  flows: number
  writers: number
}
export type SharedSystem = {
  key: string
  contact: DataFlowContact
  name: string
  title: string
  service: string
  uses: SharedUse[]
  flows: Map<string, DataFlowGraph>
  counts: Record<Direction, number>
  connections: string[]
  resources: SharedResource[]
}
export type SharedFilters = { all: boolean, search: string, direction: string, category: string, ai: boolean }

function direction(role: string): Direction {
  if (role === 'write' || role === 'request') return role
  return role === 'read' || role === 'event' ? 'read' : 'other'
}

function countFlows(uses: SharedUse[]) {
  return new Set(uses.map(u => u.flow.id)).size
}

const byName = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' })

function resources(uses: SharedUse[]) {
  const groups = new Map<string, SharedUse[]>()
  for (const use of uses) {
    const { resourceKey, resourceName, resourceKind } = use.contact
    const id = JSON.stringify([resourceKey, resourceKey ? '' : resourceKind, resourceKey ? '' : resourceName])
    const group = groups.get(id)
    if (group) group.push(use)
    else groups.set(id, [use])
  }
  return [...groups.values()].map(group => {
    const { resourceKey: key, resourceName: name, resourceKind: kind } = group[0].contact
    return {
      key, name, kind, uses: group, flows: countFlows(group),
      writers: key ? countFlows(group.filter(u => u.direction === 'write')) : 0,
    }
  }).sort((a, b) => Number(!a.key) - Number(!b.key) || b.flows - a.flows || byName.compare(a.name, b.name))
}

/** Every system in the loaded flows, most widely used first. */
export function systems(rows: DataFlowGraph[]): SharedSystem[] {
  const groups = new Map<string, SharedUse[]>()
  for (const flow of rows) {
    for (const contact of flow.contacts) {
      // An HTTP response belongs to its request. It is not a second use.
      if (contact.role === 'dependency' || contact.role === 'response') continue
      const use = { flow, contact, direction: direction(contact.role) }
      const group = groups.get(contact.systemKey)
      if (group) group.push(use)
      else groups.set(contact.systemKey, [use])
    }
  }
  const labels = systemLabels([...groups.values()].flat().map(u => ({ system: u.contact, flow: u.flow })))
  return [...groups].map(([key, uses]) => {
    const contact = uses.map(u => u.contact).reduce(preferred)
    const label = labels.get(key)
    const count = (kind: Direction) => countFlows(uses.filter(u => u.direction === kind))
    return {
      key, contact, uses,
      name: label?.name ?? contact.systemName,
      title: label?.title ?? contact.systemName,
      service: label?.subtitle ?? '',
      flows: new Map(uses.map(u => [u.flow.id, u.flow])),
      counts: { read: count('read'), write: count('write'), request: count('request'), other: count('other') },
      connections: [...new Map(uses.filter(u => u.contact.connectionKey)
        .map(u => [u.contact.connectionKey, u.contact.connectionName])).values()].sort(byName.compare),
      resources: resources(uses),
    }
  }).sort((a, b) => b.flows.size - a.flows.size || byName.compare(a.name, b.name))
}

export function summary({ counts }: Pick<SharedSystem, 'counts'>) {
  return [
    counts.write && `${counts.write} write`,
    counts.read && `${counts.read} read`,
    counts.request && `${counts.request} ${counts.request === 1 ? 'request' : 'requests'}`,
    counts.other && `${counts.other} direction unknown`,
  ].filter(Boolean).join(' · ')
}

function matches(system: SharedSystem, term: string) {
  return system.name.toLowerCase().includes(term) || system.uses.some(({ flow, contact: c }) => [
    flow.name, c.systemName, c.connectionName, c.endpoint, c.resourceKey && c.resourceName, c.plugin?.package, c.plugin?.exportName,
  ].some(text => text?.toLowerCase().includes(term)))
}

/** Unknown directions stay in both lists. Leaving them out would hide a possible use. */
function flows(system: SharedSystem, wanted: string) {
  if (wanted === 'source') return system.counts.read + system.counts.request + system.counts.other > 0
  if (wanted === 'destination') return system.counts.write + system.counts.request + system.counts.other > 0
  return true
}

/** Apply sharing last, so the search and direction never change what counts as shared. */
export function visibleSystems(list: SharedSystem[], filters: SharedFilters, keep = '') {
  const term = filters.search.trim().toLowerCase()
  const matching = list.filter(s => matches(s, term) && flows(s, filters.direction)
    && (!filters.category || systemKind(s.contact) === filters.category))
  const shown = (s: SharedSystem) => s.flows.size > 1 || filters.all
  const ai = (s: SharedSystem) => systemKind(s.contact) === 'ai' && filters.category !== 'ai'
  return {
    shown: matching.filter(s => (shown(s) && (filters.ai || !ai(s)))).concat(
      // Keep a linked system visible even when a default filter hides it.
      list.filter(s => s.key === keep && !(matching.includes(s) && shown(s) && (filters.ai || !ai(s)))),
    ),
    single: matching.filter(s => s.flows.size < 2).length,
    hiddenAi: filters.ai ? 0 : matching.filter(s => ai(s) && shown(s)).length,
  }
}

export const flowNode = (id: string) => `flow:${id}`
export const usageEdge = (flow: string, system: string) => `use:${flow}:${system}`

/** What to emphasize for a selected flow, resource or system. */
export function related(list: SharedSystem[], pick: { system: string, resource: string, flow: string }) {
  const nodes = new Set<string>()
  const edges = new Set<string>()
  function add(system: SharedSystem, uses: SharedUse[]) {
    nodes.add(system.key)
    for (const { flow } of uses) {
      nodes.add(flowNode(flow.id))
      edges.add(usageEdge(flow.id, system.key))
    }
  }
  if (pick.flow) {
    for (const system of list) if (system.flows.has(pick.flow)) add(system, system.uses)
  } else if (pick.system) {
    const system = list.find(s => s.key === pick.system)
    const resource = pick.resource ? system?.resources.find(r => r.key === pick.resource) : undefined
    if (system) add(system, resource?.uses ?? system.uses)
  }
  return { nodes: [...nodes], edges: [...edges] }
}

export function sharedMap(list: SharedSystem[], selected = '') {
  const flowsById = new Map(list.flatMap(s => [...s.flows]))
  const ordered = [...flowsById.values()].sort((a, b) => byName.compare(a.name, b.name))
  const links = list.flatMap(system => [...system.flows.values()].map(flow => {
    const kinds = new Set(system.uses.filter(u => u.flow.id === flow.id).map(u => u.direction))
    const writes = kinds.has('write') || kinds.has('request')
    const reads = kinds.has('read')
    // Place readers after the system and everything else before it.
    const forward = writes || !reads
    return {
      id: usageEdge(flow.id, system.key), system, flow, writes, reads,
      from: forward ? flowNode(flow.id) : system.key, to: forward ? system.key : flowNode(flow.id),
    }
  }))
  const positions = systemLayout([...ordered.map(f => flowNode(f.id)), ...list.map(s => s.key)], links)
  const nodes: Node<Card>[] = []
  const at = (id: string) => ({ x: positions.get(id)?.x ?? 0, y: positions.get(id)?.y ?? 0 })
  for (const flow of ordered) {
    const id = flowNode(flow.id)
    const subtitle = `Flow · v${flow.version}${flow.active ? '' : ' · Inactive'}`
    nodes.push({
      id, type: 'map', position: at(id), ariaLabel: `${flow.name}, ${subtitle}`,
      data: { title: flow.name, subtitle, kind: 'flow', muted: !flow.active },
    })
  }
  for (const system of list) {
    const size = `${system.flows.size} ${system.flows.size === 1 ? 'flow' : 'flows'}`
    const subtitle = [system.service, size].filter(Boolean).join(' · ')
    nodes.push({
      id: system.key, type: 'map', position: at(system.key),
      ariaLabel: `${system.title}, ${subtitle}, ${summary(system)}`,
      data: {
        title: system.title, subtitle: `${subtitle} · ${summary(system)}`, kind: systemKind(system.contact),
        service: serviceName(system.contact), focused: system.key === selected,
      },
    })
  }
  const pairs = new Map<string, Link[]>()
  for (const { id, system, flow, from, to, writes, reads } of links) {
    const a = positions.get(from)
    const b = positions.get(to)
    if (!a || !b) continue
    const reverse = a.x > b.x
    const verb = writes && reads ? 'reads from and writes to' : writes ? 'sends data to' : reads ? 'reads from' : 'uses'
    pairs.set(id, [{
      id, source: reverse ? to : from, target: reverse ? from : to, reverse, both: writes && reads,
      role: writes || reads ? 'route' : 'unknown', text: '', description: `${flow.name} ${verb} ${system.name}`,
      via: Math.abs(a.x - b.x) > 400 ? a.top - 20 : undefined,
    }])
  }
  return { nodes, edges: drawLinks(pairs) }
}
