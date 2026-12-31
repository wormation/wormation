import { create } from '@bufbuild/protobuf'
import { expect, it } from 'vitest'
import { DataFlowGraphSchema, DataFlowRouteSchema } from '@/gen/wormation/v1/flow_pb'
import { connections, detail, filterOverview, mergeGraphs, overview, systemLabels, systemRoutes } from './dataFlowMap'

it('packs disconnected flows into separate lanes and filters only authorized contacts', () => {
  const flows = Array.from({ length: 20 }, (_, i) => create(DataFlowGraphSchema, {
    id: `f${i}`, name: `Shipping ${i}`, active: i % 2 === 0,
    contacts: [
      { systemKey: `store${i}`, systemName: 'Store', plugin: { package: 'shop', exportName: 'order.get' } },
      { systemKey: `api${i}`, systemName: 'External API' },
    ],
  }))
  const graph = overview(connections(flows), systemRoutes(flows))
  expect(new Set(graph.nodes.map(n => `${n.position.x}:${n.position.y}`)).size).toBe(40)
  expect(new Set(graph.nodes.map(n => n.position.x)).size).toBeGreaterThan(1)
  expect(graph.edges).toHaveLength(0)
  const filters = { search: 'ORDER.GET', activeOnly: true, pluginsOnly: true, systemKey: '' }
  const rows = filterOverview(flows, filters)
  expect(rows).toHaveLength(10)
  expect(rows.every(r => r.contacts.length === 1)).toBe(true)
  expect(filterOverview(flows, { ...filters, systemKey: 'store3' })).toHaveLength(0)
  expect(filterOverview(flows, { ...filters, search: 'shop' })).toHaveLength(10)
})

it('keeps one shared system, two readers and a writer without a self-loop', () => {
  const system = { systemKey: 'warehouse', systemName: 'PostgreSQL · Warehouse' }
  const read = { ...system, role: 'read', operation: 'Select' }
  const first = create(DataFlowGraphSchema, {
    id: 'a', version: 1n, contacts: [{ ...read, nodeId: '1' }, { ...read, nodeId: '2' }],
  })
  const second = create(DataFlowGraphSchema, {
    id: 'b', contacts: [{ ...read, nodeId: '1' }, { ...system, nodeId: '2', role: 'write', operation: 'Insert' }],
    routes: [{ fromNodeId: '1', fromRole: 'read', toNodeId: '2', toRole: 'write', directed: true }],
  })
  const rows = mergeGraphs([first], [second])
  const groups = connections(rows)
  expect(groups.map(g => g.count)).toEqual([2, 1, 1])
  const graph = overview(groups, systemRoutes(rows))
  expect(graph.nodes).toHaveLength(1)
  expect(graph.edges).toHaveLength(0)
  expect(() => mergeGraphs(rows, [create(DataFlowGraphSchema, { id: 'a', version: 2n })])).toThrow('Refresh')
})

it('shows only wired system pairs, merges parallel flows, keeps reverse edges and filters without shortcuts', () => {
  const contact = (id: string, role: string) => ({ nodeId: id, role, systemName: id, systemKey: id })
  const route = (fromNodeId: string, toNodeId: string) => create(DataFlowRouteSchema, { fromNodeId, toNodeId, fromRole: 'read', toRole: 'write', directed: true })
  const first = create(DataFlowGraphSchema, {
    id: 'one', version: 3n,
    contacts: [contact('A', 'read'), contact('B', 'write'), contact('B', 'read'), contact('C', 'write'), contact('D', 'dependency')],
  })
  const last = create(DataFlowGraphSchema, { id: 'one', version: 3n, routes: [route('A', 'B'), route('B', 'C')] })
  expect(systemRoutes([last])).toHaveLength(0)
  const second = create(DataFlowGraphSchema, { ...first, id: 'two', routes: [route('A', 'B')] })
  const third = create(DataFlowGraphSchema, { id: 'three', contacts: [contact('B', 'read'), contact('A', 'write')], routes: [route('B', 'A')] })
  const rows = mergeGraphs([first], [last, second, third])
  const routes = systemRoutes(rows)
  expect(routes[0].flows.size).toBe(2)
  const graph = overview(connections(rows), routes)
  expect(graph.nodes).toHaveLength(3)
  expect(graph.edges.filter(e => e.markerEnd)).toHaveLength(2)
  expect(graph.edges.filter(e => e.markerStart)).toHaveLength(1)
  const focused = filterOverview(rows, { systemKey: 'A', search: '', activeOnly: false, pluginsOnly: false })
  expect(systemRoutes(focused)).toHaveLength(2)
  expect(overview(connections(focused), systemRoutes(focused)).nodes.map(n => n.id)).toEqual(['A', 'B'])
  const hidden = { ...rows[0], contacts: rows[0].contacts.filter(c => c.systemKey !== 'B') }
  expect(systemRoutes([hidden])).toHaveLength(0)
})

it('shows all steps on demand with independent roots, loop boundaries, joins and ports', () => {
  const ids = ['a', 'map', 'parse', 'if', 'yes', 'no', 'merge', 'loop', 'body', 'b', 'other']
  const flow = create(DataFlowGraphSchema, {
    steps: ids.map(id => ({ id, name: id, kind: `core.${id}`, trigger: ['a', 'b'].includes(id), reachable: true })),
    wires: [
      ['a', 'map'], ['map', 'parse'], ['parse', 'if'], ['if', 'yes', 'true'], ['if', 'no', 'false'],
      ['yes', 'merge', 'main', 'input1'], ['no', 'merge', 'main', 'input2'], ['merge', 'loop'],
      ['loop', 'body', 'body'], ['b', 'other'],
    ].map(([from, to, fromPort = 'main', toPort = 'main']) => ({ from, to, fromPort, toPort })),
  })
  const compact = detail(flow)
  expect(overview(connections([flow]), systemRoutes([flow])).nodes).toHaveLength(0)
  expect(compact.edges.map(e => e.label)).toEqual(expect.arrayContaining(['true → main', 'false → main', 'main → input2', 'body → main']))
  expect(compact.edges.filter(e => e.source === 'b').map(e => e.target)).toEqual(['other'])
  expect(compact.nodes).toHaveLength(ids.length)
})

it('distinguishes same-name systems and preserves a shortcut only when wired', () => {
  const graph = create(DataFlowGraphSchema, {
    id: 'replication',
    contacts: ['aaaaaa', 'bbbbbb', 'cccccc'].map(key => ({
      nodeId: key, systemKey: key, systemName: `PostgreSQL · Store · ${key}`, role: 'unknown',
    })),
    routes: [['aaaaaa', 'bbbbbb'], ['bbbbbb', 'cccccc'], ['aaaaaa', 'cccccc'], ['cccccc', 'aaaaaa']]
      .map(([fromNodeId, toNodeId]) => ({ fromNodeId, toNodeId, fromRole: 'unknown', toRole: 'unknown' })),
  })
  const routes = systemRoutes([graph])
  const map = overview(connections([graph]), routes)
  expect(new Set(map.nodes.map(n => n.data.subtitle)).size).toBe(3)
  expect(map.edges).toHaveLength(3)
  expect(map.edges.filter(edge => edge.data?.via !== undefined)).toHaveLength(1)
  expect(routes[2].flows.get(graph.id)?.pairs).toHaveLength(2)
})

it('identifies separate Gmail endpoints by published step and export without implying a shared account', () => {
  const status = 'Endpoint unspecified or hidden'
  const systemName = 'Plugin · gmail'
  const plugin = { package: 'gmail', version: '0.4.0', source: 'installed', status: 'available' }
  const flow = create(DataFlowGraphSchema, {
    id: 'mail', name: 'Inbox triage', active: true,
    contacts: [
      { nodeId: 'in', nodeName: 'On message received', systemKey: '0a6749', systemName, status,
        role: 'event', plugin: { ...plugin, exportName: 'gmail.messageReceived' } },
      { nodeId: 'out', nodeName: 'Gmail · 0.4.0', systemKey: 'c5c6a8', systemName, status,
        role: 'unknown', plugin: { ...plugin, exportName: 'gmail.messages' } },
    ],
    routes: [{ fromNodeId: 'in', fromRole: 'event', toNodeId: 'out', toRole: 'unknown' }],
  })
  const graph = overview(connections([flow]), systemRoutes([flow]))
  expect(graph.nodes.map(n => [n.data.title, n.data.subtitle])).toEqual([
    ['Gmail', 'On message received'], ['Gmail', 'Messages'],
  ])
  expect(graph.nodes[0].ariaLabel).toContain(status)
  expect(graph.nodes[1].data.hint).toContain('Inbox triage')
  expect(graph.edges[0].ariaLabel).toBe('Gmail · On message received and Gmail · Messages')
  expect(graph.edges[0].markerEnd).toBeUndefined()
  const filtered = filterOverview([flow], { search: 'On message', systemKey: '', activeOnly: false, pluginsOnly: false })
  expect(filtered[0].contacts.map(c => c.nodeId)).toEqual(['in'])
})

it('uses flow names to distinguish identical steps and keeps real connection failures visible', () => {
  const status = 'Dynamic or unavailable destination'
  const flows = ['Orders', 'Invoices'].map(name => create(DataFlowGraphSchema, {
    id: name, name, contacts: ['request', 'response'].map(role => ({
      role, nodeId: 'api', nodeName: 'Notify partner', systemKey: name, systemName: 'HTTP', status,
    })),
  }))
  flows[0].contacts.push(...create(DataFlowGraphSchema, { contacts: [
    { ...flows[0].contacts[0], nodeId: 'second', systemKey: 'again' },
    { nodeId: 'db', systemKey: 'store', systemName: 'PostgreSQL', status: 'Missing connection' },
  ] }).contacts)
  const groups = connections(flows)
  const labels = systemLabels(groups)
  expect(labels.get('Orders')?.name).toBe('HTTP · Notify partner · Orders')
  expect(labels.get('Invoices')?.name).toBe('HTTP · Notify partner · Invoices')
  expect(labels.get('again')?.name).toBe('HTTP · Notify partner · Orders #2')
  const graph = overview(groups, [])
  expect(graph.nodes).toHaveLength(4)
  expect(graph.nodes.find(n => n.id === 'store')?.data.subtitle).toBe('Missing connection')
})

it('keeps linked systems in different columns even between two cycles', () => {
  const graph = create(DataFlowGraphSchema, {
    id: 'cycles',
    contacts: ['a', 'b', 'c', 'd'].map(key => ({ nodeId: key, systemKey: key })),
    routes: [['a', 'b'], ['b', 'a'], ['c', 'd'], ['d', 'c'], ['c', 'a']]
      .map(([fromNodeId, toNodeId]) => ({ fromNodeId, toNodeId, directed: true })),
  })
  const map = overview(connections([graph]), systemRoutes([graph]))
  const x = new Map(map.nodes.map(n => [n.id, n.position.x]))
  expect(x.size).toBe(4)
  expect(map.edges).toHaveLength(5)
  for (const edge of map.edges) expect(x.get(edge.source)).not.toBe(x.get(edge.target))
})

it('keeps unreachable plugin steps visible and unknown operations arrowless', () => {
  const plugin = { source: 'development', package: 'shop', exportName: 'shop.order', status: 'available' }
  const flow = create(DataFlowGraphSchema, {
    id: 'orders',
    steps: [{ id: 'one' }, { id: 'two', plugin }, { id: 'three' }, { id: 'four' }],
    wires: [['one', 'two'], ['two', 'three'], ['three', 'four']].map(([from, to]) => ({ from, to, fromPort: 'main', toPort: 'main' })),
  })
  const node = detail(flow).nodes.find(n => n.id === 'two')
  expect(node?.data).toMatchObject({ kind: 'plugin', muted: true, subtitle: 'Plugin · shop · shop.order · Development link' })
  const live = create(DataFlowGraphSchema, {
    id: 'orders', contacts: [{ nodeId: 'two', systemKey: 'shop', role: 'unknown', operation: 'Uses', plugin },
      { nodeId: 'one', systemKey: 'db', role: 'read' }],
    routes: [{ fromNodeId: 'one', fromRole: 'read', toNodeId: 'two', toRole: 'unknown' }],
  })
  const graph = overview(connections([live]), systemRoutes([live]))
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
  const card = overview(groups, systemRoutes(flows)).nodes.find(n => n.id === 'warehouse')
  expect(card?.data.subtitle).toContain('2 flows')
  expect(card?.data.subtitle).not.toContain('shop.order')
})
