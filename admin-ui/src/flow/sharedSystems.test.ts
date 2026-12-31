import { create } from '@bufbuild/protobuf'
import { expect, it } from 'vitest'
import { DataFlowGraphSchema } from '@/gen/wormation/v1/flow_pb'
import { related, sharedMap, summary, systems, visibleSystems } from './sharedSystems'

const db = { systemKey: 'db', systemName: 'PostgreSQL · Warehouse · db', category: 'database' }
const table = (name: string) => ({ resourceKey: name, resourceName: name, resourceKind: 'table' })
const flow = (id: string, contacts: object[]) => create(DataFlowGraphSchema, { id, name: id, active: true, contacts })
const filters = { all: false, search: '', direction: '', category: '', ai: false }

const rows = [
  flow('Import', [{ ...db, ...table('orders'), nodeId: 'a', role: 'write' }, { ...db, ...table('orders'), nodeId: 'b', role: 'write' }]),
  flow('Sync', [{ ...db, ...table('orders'), nodeId: 'a', role: 'write' }]),
  flow('Export', [{ ...db, ...table('orders'), nodeId: 'a', role: 'read' }]),
  flow('Report', [{ ...db, ...table('customers'), nodeId: 'a', role: 'read' }]),
]

it('counts flows rather than nodes and marks tables with several writers', () => {
  const [system] = systems(rows)
  expect(system.flows.size).toBe(4)
  expect(summary(system)).toBe('2 write · 2 read')
  expect(system.resources.map(r => [r.name, r.flows, r.writers])).toEqual([['orders', 3, 2], ['customers', 1, 0]])
})

it('never treats unknown resources as the same one', () => {
  const unknown = { ...db, resourceName: 'SQL query · table not known', resourceKind: 'table', nodeId: 'a', role: 'write' }
  const [system] = systems([flow('One', [unknown]), flow('Two', [unknown])])
  expect(system.flows.size).toBe(2)
  expect(system.resources).toMatchObject([{ key: '', writers: 0 }])
})

it('draws writers before a system, readers after it, and both arrowheads for a flow that does both', () => {
  const both = flow('Both', [{ ...db, nodeId: 'a', role: 'read' }, { ...db, nodeId: 'b', role: 'write' }])
  const unknown = flow('Raw', [{ ...db, nodeId: 'a', role: 'unknown' }])
  const map = sharedMap(systems([...rows, both, unknown]))
  expect(map.nodes.filter(n => n.id === 'db')).toHaveLength(1)
  const x = (id: string) => map.nodes.find(n => n.id === id)?.position.x ?? NaN
  expect(x('flow:Import')).toBeLessThan(x('db'))
  expect(x('flow:Export')).toBeGreaterThan(x('db'))
  const edge = (id: string) => map.edges.find(e => e.id === `use:${id}:db`)
  expect(edge('Import')).toMatchObject({ source: 'flow:Import', target: 'db', markerStart: undefined })
  expect(edge('Export')).toMatchObject({ source: 'db', target: 'flow:Export', markerStart: undefined })
  expect(edge('Export')?.markerEnd).toBeDefined()
  expect(edge('Both')?.markerStart).toBeDefined()
  expect(edge('Both')?.markerEnd).toBeDefined()
  expect(edge('Raw')?.markerEnd).toBeUndefined()
  expect(edge('Raw')?.style).toMatchObject({ strokeDasharray: '6 4' })
})

it('keeps sharing independent of the search and hides AI providers and single uses with a count', () => {
  const ai = { systemKey: 'ai', systemName: 'AI provider · Models · ai', category: 'ai', nodeId: 'm', role: 'unknown' }
  const api = { systemKey: 'api', systemName: 'https://api.test', category: 'api', nodeId: 'h' }
  const list = systems([
    ...rows, flow('Chat', [ai, { ...api, role: 'request' }, { ...api, role: 'response' }]), flow('Agent', [ai]),
  ])
  expect(visibleSystems(list, filters)).toMatchObject({ shown: [{ key: 'db' }], single: 1, hiddenAi: 1 })
  expect(visibleSystems(list, { ...filters, ai: true }).shown.map(s => s.key)).toEqual(['db', 'ai'])
  expect(visibleSystems(list, { ...filters, category: 'ai' }).shown.map(s => s.key)).toEqual(['ai'])
  expect(visibleSystems(list, filters, 'ai').shown.map(s => s.key)).toEqual(['db', 'ai'])
  expect(visibleSystems(list, { ...filters, search: 'import' }).shown[0].flows.size).toBe(4)
  expect(visibleSystems(list, { ...filters, search: 'customers' }).shown).toHaveLength(1)
  expect(visibleSystems(list, { ...filters, all: true, direction: 'source' }).shown.map(s => s.key)).toEqual(['db', 'api'])
  expect(summary(list.find(s => s.key === 'api') ?? list[0])).toBe('1 request')
  const readers = systems(rows.slice(2))
  expect(visibleSystems(readers, { ...filters, direction: 'destination' }).shown).toHaveLength(0)
})

it('highlights a table with its flows, or a flow with everyone sharing its systems', () => {
  const list = systems([...rows, flow('Other', [{ systemKey: 'x', role: 'read', nodeId: 'a' }])])
  const table = related(list, { system: 'db', resource: 'customers', flow: '' })
  expect(table).toEqual({ nodes: ['db', 'flow:Report'], edges: ['use:Report:db'] })
  const shared = related(list, { system: '', resource: '', flow: 'Report' })
  expect(shared.nodes).toContain('flow:Import')
  expect(shared.nodes).not.toContain('x')
})

it('names a system after its connection even if a bare URL arrives first', () => {
  const list = systems([
    flow('A', [{ systemKey: 'shop', systemName: 'https://shop.test', nodeId: 'a', role: 'request' }]),
    flow('B', [{ systemKey: 'shop', systemName: 'Plugin · shop · Main store · shop', connectionKey: 'c', connectionName: 'Main store',
      nodeId: 'a', role: 'unknown', plugin: { package: 'shop', exportName: 'orders' } }]),
  ])
  expect(list[0].name).toContain('Main store')
  expect(list[0].flows.size).toBe(2)
})
