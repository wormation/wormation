import { create } from '@bufbuild/protobuf'
import { expect, it } from 'vitest'
import { FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { cacheInputs, cacheReason, lookupInputs, lookupMode, wrapCache } from './cache'
import { fromGraph, toGraph } from './convert'

const request = {
  url: 'https://catalog.example.org/product', responseFormat: 'json',
  query: [
    { name: 'store', value: '{{ $json.store }}' },
    { name: 'sku', value: '{{ $json.sku }}' },
    { name: 'sku', value: '{{ $json.store }}' },
    { name: 'format', value: 'public' },
  ],
}
const flow = () => create(FlowSchema, {
  id: 'products',
  nodes: [
    { id: 'orders', type: 'core.if' },
    { id: 'get', type: 'core.http', configJson: JSON.stringify(request), behaviorVersion: 2,
      settings: { timeoutMs: 2000, retry: { maxAttempts: 2 } } },
    { id: 'totals', type: 'core.merge' },
  ],
  edges: [{ from: 'orders', fromPort: 'true', to: 'get' }, { from: 'get', to: 'totals', toPort: 'input2' }],
})

it('explains bypasses without displaying unknown diagnostic text', () => {
  expect(cacheReason('outside_live_publication')).toContain('current publication')
  expect(cacheReason('outside_saved_draft')).toContain('Save the draft')
  expect(cacheReason('too_large')).toContain('16 KiB')
  expect(cacheReason('private upstream text')).not.toContain('private')
})

it('preserves the original request, branch, merge slot and settings across a Cache round trip', () => {
  const before = flow()
  const { graph, frame } = wrapCache(before, new Set(['get']))
  expect(before).toEqual(flow())
  expect(lookupInputs(before.nodes[1])).toEqual(['store', 'sku'])
  expect(lookupMode({ inputs: ['sku'] })).toBe(true)
  expect(lookupMode({ mode: 'preserve', inputs: [] })).toBe(false)
  const canvas = toGraph(graph)
  expect(canvas.nodes.find(n => n.id === 'get')?.parentId).toBe(frame)
  const saved = fromGraph(canvas.nodes, canvas.edges)
  expect(saved.nodes.find(n => n.id === 'get')).toMatchObject({
    behaviorVersion: 2, configJson: before.nodes[1].configJson,
  })
  expect(saved.nodes.find(n => n.id === 'get')?.settings).toEqual(before.nodes[1].settings)
  expect(saved.nodes.find(n => n.id === frame)?.settings).toBeUndefined()
  expect(saved.edges).toMatchObject([
    { from: frame, fromPort: 'body', to: 'get' },
    { from: 'orders', fromPort: 'true', to: frame },
    { from: frame, to: 'totals', toPort: 'input2' },
  ])
})

it('can wrap a new step before its upstream connection is drawn', () => {
  const before = flow()
  before.edges.shift()
  const { graph, frame } = wrapCache(before, new Set(['get']))
  expect(graph.edges).toMatchObject([
    { from: frame, fromPort: 'body', to: 'get' },
    { from: frame, to: 'totals', toPort: 'input2' },
  ])
})

it('keeps internal edges and expressions while wrapping a connected selection in any order', () => {
  const before = flow()
  const input = create(FlowSchema, {
    nodes: [...before.nodes, { id: 'price', type: 'core.set', configJson: `{"value":"{{ $('get').price }}"}` }],
    edges: [before.edges[0], { from: 'get', to: 'price' }, { ...before.edges[1], from: 'price' }],
  })
  const { graph, frame } = wrapCache(input, new Set(['price', 'get']))
  const canvas = toGraph(graph)
  expect(canvas.nodes.filter(n => n.parentId === frame).map(n => n.id)).toEqual(['get', 'price'])
  expect(canvas.nodes.find(n => n.id === frame)?.data.config).toEqual({ mode: 'preserve', ttlSeconds: 3600 })
  expect(fromGraph(canvas.nodes, canvas.edges).edges).toMatchObject([
    { from: frame, fromPort: 'body', to: 'get' },
    { from: 'orders', fromPort: 'true', to: frame },
    { from: 'get', to: 'price' },
    { from: frame, to: 'totals', toPort: 'input2' },
  ])
  expect(() => wrapCache(input, new Set(['get', 'totals']))).toThrow()
  expect(() => wrapCache(graph, new Set(['price']))).toThrow()
})

it('refuses dependencies and pins and keeps HTTP lookup restrictions separate', () => {
  for (const value of ['{{ $now }}', '{{ $json.sku + 1 }}', '{{ $json.__proto__ }}', 'x{{ $json.id }}']) {
    expect(() => cacheInputs({ query: [{ name: 'sku', value }] })).toThrow()
  }
  for (const bad of [{ method: 'PUT' }, { paginate: true }, { credential: 'hidden' }, { url: 'http://localhost' },
    { url: 'https://localhost' }, { url: 'https://127.1' }]) {
    const graph = flow()
    graph.nodes[1].configJson = JSON.stringify({ ...request, ...bad })
    expect(() => lookupInputs(graph.nodes[1])).toThrow()
    expect(() => wrapCache(graph, new Set(['get']))).not.toThrow()
  }
  const graph = flow()
  graph.nodes[2].configJson = JSON.stringify({ price: '{{ $("get").price }}' })
  expect(() => wrapCache(graph, new Set(['get']))).toThrow(/references/)
  graph.nodes[2].configJson = JSON.stringify({ price: '{{ $(("g\\u0065t")).price }}' })
  expect(() => wrapCache(graph, new Set(['get']))).toThrow(/references/)
  graph.nodes[2].configJson = JSON.stringify({ example: "text $('get').price" })
  expect(() => wrapCache(graph, new Set(['get']))).not.toThrow()
  graph.nodes[1].pinDataJson = '{"main":[{}]}'
  expect(() => wrapCache(graph, new Set(['get']))).toThrow(/pins/)
})
