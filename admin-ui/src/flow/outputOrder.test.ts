import { create, fromJsonString } from '@bufbuild/protobuf'
import { enableAutoUnmount, mount } from '@vue/test-utils'
import { afterEach, expect, it } from 'vitest'
import { FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { fromGraph, graphEdge, toGraph } from './convert'
import { draftDiff } from './draftDiff'
import { copyGraph, duplicateGraph, layoutGraph } from './editorCommands'
import { portableFlow } from './exportFlow'
import type { Wire } from './frames'
import { outputOrder, reorderOutputs } from './outputOrder'
import OutputOrderPanel from './OutputOrderPanel.vue'

enableAutoUnmount(afterEach)

const edge = (target: string, from = 's', fromPort = 'main', toPort = 'main') =>
  graphEdge(from, fromPort, target, toPort)
const split = [edge('a', 's', 'true'), edge('s', 'x'), edge('b', 's', 'false'), edge('c', 's', 'true')]
function graph(edges: Wire[], type = 'core.if') {
  const { nodes } = toGraph(create(FlowSchema, { nodes: [
    { id: 's', type }, { id: 'x', type: 'trigger.start' },
    ...['a', 'b', 'c'].map(id => ({ id, type: 'core.noop', name: id === 'c' ? '' : 'Prepare' })),
  ] }))
  const byId = new Map(nodes.map(node => [node.id, node]))
  const incoming = new Map(nodes.map(node => [node.id, edges.filter(e => e.target === node.id)]))
  return { order: outputOrder(nodes[0], edges, byId, incoming), nodes }
}

it('ranks across named outputs and changes only the original source slots', () => {
  const { order } = graph(split)
  if (!order) throw Error('Expected split')
  expect(order.rows.map(row => [row.label, row.ports])).toEqual([
    ['c', ['true']], ['Prepare (b)', ['false']], ['Prepare (a)', ['true']],
  ])
  const moved = reorderOutputs(split, order, ['b', 'a', 'c'])
  expect(moved?.edges).toEqual([split[3], split[1], split[0], split[2]])
  expect(moved?.edges?.[3]).toBe(split[2])
  for (const ids of [['a'], ['c', 'b', 'a'], ['a', 'a', 'b'], ['x', 'a', 'c']]) {
    expect(reorderOutputs(split, order, ids)).toBeUndefined()
  }
})

it('hides linear paths and ownership wires, includes hidden peers and compacts after deletion', () => {
  const edges = [edge('a', 's', 'body'), { ...edge('b'), hidden: true }, edge('c')]
  expect(graph(edges, 'core.loop').order?.slots).toEqual([2, 1])
  expect(graph(edges.slice(0, 2), 'core.loop').order).toBeUndefined()
  expect(graph(edges, 'plugin.custom').order?.slots).toEqual([2, 1, 0])
  expect(graph([]).order).toBeUndefined()
})

it('blocks a crossed input, but allows a move that keeps the same input sequence', () => {
  const edges = [edge('a'), edge('a', 'x'), edge('b'), edge('c')]
  const { order } = graph(edges)
  if (!order) throw Error('Expected split')
  expect(order.rows[2].waits).toBe(true)
  expect(reorderOutputs(edges, order, ['a', 'b', 'c'])?.error).toContain('a · main')
  expect(reorderOutputs(edges, order, ['b', 'c', 'a'])?.edges?.slice(0, 2)).toEqual(edges.slice(0, 2))
})

it('allows crossing an independent named input and keeps each connection on its original ports', () => {
  const edges = [edge('a', 's', 'error', 'input1'), edge('a', 'x', 'main', 'input2'), edge('b')]
  const { order } = graph(edges)
  if (!order) throw Error('Expected split')
  expect(order.rows[1]).toMatchObject({ waits: true, ports: ['error → input1'] })
  expect(reorderOutputs(edges, order, ['a', 'b'])?.edges).toEqual([...edges].reverse())
})

it('preserves order in conversion, layout, duplication and JSON export, and compares shared edges', () => {
  const { nodes, order } = graph(split)
  if (!order) throw Error('Expected split')
  const edges = reorderOutputs(split, order, ['a', 'c', 'b'])?.edges
  if (!edges) throw Error('Missing reordered edges')
  const flow = create(FlowSchema, fromGraph(nodes, edges))
  expect(toGraph(flow).edges).toEqual(edges)
  expect(fromJsonString(FlowSchema, portableFlow(flow).json).edges).toEqual(flow.edges)
  for (const axis of ['x', 'y'] as const) {
    expect(toGraph({ nodes: layoutGraph(flow, axis), edges: flow.edges }).edges).toEqual(edges)
  }
  const ids = new Set(nodes.map(n => n.id))
  const copy = duplicateGraph(copyGraph(flow, ids), ids)
  expect(copy.edges.map(e => e.to)).toEqual([copy.nodes[3].id, copy.nodes[0].id, copy.nodes[4].id, copy.nodes[2].id])
  const old = create(FlowSchema, fromGraph(nodes, split))
  expect(draftDiff(flow, old)).toEqual(['Connection order differs'])
  old.edges.pop()
  expect(draftDiff(flow, old)).toContain('Connection order differs')
  expect(draftDiff(flow, { ...flow, edges: flow.edges.slice(1) })).not.toContain('Connection order differs')
})

it('groups repeated targets, withholds ranks and blocks edits', () => {
  const edges = [edge('a', 's', 'true'), edge('a', 's', 'false'), edge('b')]
  const { order } = graph(edges)
  if (!order) throw Error('Expected split')
  const panel = mount(OutputOrderPanel, { props: { order, readonly: false, parallel: false } })
  expect(panel.findAll('li')).toHaveLength(2)
  expect(panel.text()).toContain('true')
  expect(panel.find('button').exists()).toBe(false)
  expect(reorderOutputs(edges, order, ['a', 'b'])).toBeUndefined()
})

it('cancels stale drags, supports keyboard moves and hides controls in read-only mode', async () => {
  const { order } = graph(split)
  if (!order) throw Error('Expected split')
  const panel = mount(OutputOrderPanel, { props: { order, readonly: false, parallel: true } })
  expect(panel.text()).toContain('parallel')
  const grip = panel.get('[draggable]')
  await grip.trigger('keydown', { key: 'ArrowUp' })
  await grip.trigger('dragstart', { dataTransfer: { setData() {} } })
  await panel.get('li').trigger('drop')
  expect(panel.emitted('reorder')).toBeUndefined()
  await grip.trigger('dragstart', { dataTransfer: { setData() {} } })
  await grip.trigger('keydown', { key: 'Escape' })
  await panel.findAll('li')[2].trigger('drop')
  expect(panel.emitted('reorder')).toBeUndefined()
  await grip.trigger('dragstart', { dataTransfer: { setData() {} } })
  await panel.setProps({ order: { ...order } })
  await panel.findAll('li')[2].trigger('drop')
  expect(panel.emitted('reorder')).toBeUndefined()
  await grip.trigger('keydown', { key: 'ArrowDown' })
  expect(panel.emitted('reorder')).toEqual([[order, ['b', 'c', 'a']]])
  await panel.setProps({ readonly: true })
  expect(panel.find('button').exists()).toBe(false)
})
