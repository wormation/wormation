import { create } from '@bufbuild/protobuf'
import { expect, it } from 'vitest'
import { DataFlowGraphSchema } from '@/gen/wormation/v1/flow_pb'
import { connections, detail, filterOverview, mergeGraphs, overview } from './dataFlowMap'

it('packs disconnected flows into separate lanes and filters only authorized contacts', () => {
  const flows = Array.from({ length: 20 }, (_, i) => create(DataFlowGraphSchema, {
    id: `f${i}`, name: `Shipping ${i}`, active: i % 2 === 0,
    contacts: [
      { systemKey: `store${i}`, systemName: 'Store', plugin: { package: 'shop', exportName: 'order.get' } },
      { systemKey: `api${i}`, systemName: 'External API' },
    ],
  }))
  const graph = overview(flows, connections(flows))
  expect(new Set(graph.nodes.map(n => `${n.position.x}:${n.position.y}`)).size).toBe(60)
  expect(new Set(graph.nodes.filter(n => n.data.kind === 'flow').map(n => n.position.x)).size).toBeGreaterThan(1)
  const filters = { search: 'ORDER.GET', activeOnly: true, pluginsOnly: true, systemKey: '' }
  const rows = filterOverview(flows, filters)
  expect(rows).toHaveLength(10)
  expect(rows.every(r => r.contacts.length === 1)).toBe(true)
  expect(filterOverview(flows, { ...filters, systemKey: 'store3' })).toHaveLength(0)
  expect(filterOverview(flows, { ...filters, search: 'shop' })).toHaveLength(10)
})

it('keeps one shared system, two readers and a writer with opposite arrowheads', () => {
  const system = { systemKey: 'warehouse', systemName: 'PostgreSQL · Warehouse' }
  const read = { ...system, role: 'read', operation: 'Select' }
  const first = create(DataFlowGraphSchema, {
    id: 'a', version: 1n, contacts: [{ ...read, nodeId: '1' }, { ...read, nodeId: '2' }],
  })
  const second = create(DataFlowGraphSchema, {
    id: 'b', contacts: [{ ...read, nodeId: '1' }, { ...system, nodeId: '2', role: 'write', operation: 'Insert' }],
  })
  const rows = mergeGraphs([first], [second])
  const groups = connections(rows)
  expect(groups.map(g => g.count)).toEqual([2, 1, 1])
  const graph = overview(rows, groups)
  expect(graph.nodes).toHaveLength(3)
  expect(graph.edges.filter(edge => edge.markerEnd)).toHaveLength(2)
  expect(graph.edges.filter(edge => edge.markerStart)).toHaveLength(1)
  expect(() => mergeGraphs(rows, [create(DataFlowGraphSchema, { id: 'a', version: 2n })])).toThrow('Refresh')
})

it('collapses only internal chains and preserves independent roots, loop boundaries, joins and ports', () => {
  const ids = ['a', 'map', 'parse', 'if', 'yes', 'no', 'merge', 'loop', 'body', 'b', 'other']
  const flow = create(DataFlowGraphSchema, {
    steps: ids.map(id => ({ id, name: id, kind: `core.${id}`, trigger: ['a', 'b'].includes(id), reachable: true })),
    wires: [
      ['a', 'map'], ['map', 'parse'], ['parse', 'if'], ['if', 'yes', 'true'], ['if', 'no', 'false'],
      ['yes', 'merge', 'main', 'input1'], ['no', 'merge', 'main', 'input2'], ['merge', 'loop'],
      ['loop', 'body', 'body'], ['b', 'other'],
    ].map(([from, to, fromPort = 'main', toPort = 'main']) => ({ from, to, fromPort, toPort })),
  })
  const compact = detail(flow, false)
  expect(compact.nodes.filter(n => n.data.kind === 'group').map(n => n.id)).toEqual(['map'])
  expect(compact.edges.map(e => e.label)).toEqual(expect.arrayContaining(['true → main', 'false → main', 'main → input2', 'body → main']))
  expect(compact.edges.filter(e => e.source === 'b').map(e => e.target)).toEqual(['other'])
  expect(detail(flow, true).nodes).toHaveLength(ids.length)
})

it('keeps unreachable plugin steps visible and unknown operations arrowless', () => {
  const plugin = { source: 'development', package: 'shop', exportName: 'shop.order', status: 'available' }
  const flow = create(DataFlowGraphSchema, {
    id: 'orders',
    steps: [{ id: 'one' }, { id: 'two', plugin }, { id: 'three' }, { id: 'four' }],
    wires: [['one', 'two'], ['two', 'three'], ['three', 'four']].map(([from, to]) => ({ from, to, fromPort: 'main', toPort: 'main' })),
  })
  const node = detail(flow, false).nodes.find(n => n.id === 'two')
  expect(node?.data).toMatchObject({ kind: 'plugin', muted: true, subtitle: 'Plugin · shop · shop.order · Development link' })
  const live = create(DataFlowGraphSchema, {
    id: 'orders', contacts: [{ nodeId: 'two', systemKey: 'shop', role: 'unknown', operation: 'Uses', plugin }],
  })
  const graph = overview([live], connections([live]))
  expect(graph.nodes.find(n => n.id === 'shop')?.data.kind).toBe('plugin')
  expect(graph.edges[0]?.markerStart).toBeUndefined()
  expect(graph.edges[0]?.markerEnd).toBeUndefined()
})

it('lists every plugin export and pin sharing a connection, once per group', () => {
  const use = { systemKey: 'warehouse', role: 'unknown', operation: 'Uses' }
  const plugin = { source: 'installed', package: 'shop', exportName: 'shop.order', status: 'available', version: '1.0.0' }
  const flows = [create(DataFlowGraphSchema, {
    id: 'import', contacts: [
      { ...use, nodeId: 'get', plugin }, { ...use, nodeId: 'again', plugin },
      { ...use, nodeId: 'save', plugin: { ...plugin, exportName: 'shop.save', version: '1.1.0' } },
    ],
  }), create(DataFlowGraphSchema, {
    id: 'export', contacts: [{ ...use, nodeId: 'get', plugin: { ...plugin, version: '2.0.0' } }],
  })]
  const groups = connections(flows)
  expect(groups[0]?.pluginLabels).toEqual(['shop.order · 1.0.0', 'shop.save · 1.1.0'])
  const card = overview(flows, groups).nodes.find(n => n.id === 'warehouse')
  expect(card?.data.subtitle).toBe('shop.order · 1.0.0, shop.save · 1.1.0, shop.order · 2.0.0')
})
