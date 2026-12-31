import { create, fromJsonString, toJsonString } from '@bufbuild/protobuf'
import { describe, expect, it } from 'vitest'

import { FlowSchema } from '@/gen/wormation/v1/flow_pb'

import { dataFields } from './dataMapping'
import { fromGraph, toGraph } from './convert'
import { connectedOnSide, copyGraph, duplicateGraph, EditorHistory, layoutGraph, preservesTrigger } from './editorCommands'

describe('editor commands', () => {
  it('selects upstream and downstream paths without crossing into parallel branches', () => {
    const { nodes, edges } = toGraph(create(FlowSchema, {
      nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'before', type: 'core.noop', x: 100 },
        { id: 'anchor', type: 'core.noop', x: 200 },
        { id: 'after', type: 'core.noop', x: 300 },
        { id: 'end', type: 'core.noop', x: 400 },
        { id: 'otherLeft', type: 'core.noop', x: 100, y: 200 },
        { id: 'otherRight', type: 'core.noop', x: 300, y: 200 },
      ],
      edges: [
        { from: 'start', to: 'before' }, { from: 'before', to: 'anchor' },
        { from: 'anchor', to: 'after' }, { from: 'after', to: 'end' },
        { from: 'start', to: 'otherLeft' }, { from: 'otherLeft', to: 'otherRight' },
        { from: 'otherRight', to: 'end' },
      ],
    }))
    const byId = new Map(nodes.map(node => [node.id, node]))
    const anchor = byId.get('anchor')
    if (!anchor) throw new Error('Missing anchor')
    expect(connectedOnSide(anchor, byId, edges, 'left')).toEqual(new Set(['anchor', 'before', 'start']))
    expect(connectedOnSide(anchor, byId, edges, 'right')).toEqual(new Set(['anchor', 'after', 'end']))
  })

  it('checks canvas positions relative to the anchor even when a path doubles back', () => {
    const { nodes, edges } = toGraph(create(FlowSchema, {
      nodes: [
        { id: 'anchor', type: 'trigger.start', x: 200 },
        { id: 'bend', type: 'core.noop', x: 100 },
        { id: 'end', type: 'core.noop', x: 400 },
      ],
      edges: [{ from: 'anchor', to: 'bend' }, { from: 'bend', to: 'end' }],
    }))
    const byId = new Map(nodes.map(node => [node.id, node]))
    const anchor = byId.get('anchor')
    if (!anchor) throw new Error('Missing anchor')
    expect(connectedOnSide(anchor, byId, edges, 'right')).toEqual(new Set(['anchor', 'end']))
  })

  it.each(['x', 'y'] as const)('lays out measured dependency levels along %s in draft order', (axis) => {
    const graph = create(FlowSchema, {
      nodes: [
        { id: 'one', type: 'trigger.start' },
        { id: 'note', type: 'core.note', x: -220, y: 30 },
        { id: 'two', type: 'trigger.cron' },
        { id: 'split', type: 'core.if' },
        { id: 'left', type: 'core.noop', disabled: true },
        { id: 'right', type: 'core.noop' },
        { id: 'merge', type: 'core.merge' },
        { id: 'alone', type: 'core.noop' },
      ],
      edges: [
        { from: 'two', to: 'split' }, { from: 'one', to: 'split' },
        { from: 'split', fromPort: 'false', to: 'right' },
        { from: 'split', fromPort: 'true', to: 'left' },
        { from: 'left', to: 'merge', toPort: 'input1' },
        { from: 'right', to: 'merge', toPort: 'input2' },
      ],
    })
    const measure = (id: string) => ({
      width: id === 'right' ? 510 : 108, height: id === 'one' || id === 'left' ? 430 : 120,
    })
    const nodes = layoutGraph(graph, axis, measure)
    const at = (id: string) => {
      const node = nodes.find(n => n.id === id)
      if (!node) throw new Error(id)
      return node
    }
    const cross = axis === 'x' ? 'y' : 'x'
    expect(at('note')).toBe(graph.nodes[1])
    expect(at('left').disabled).toBe(true)
    expect(at('one')[cross]).toBeLessThan(at('two')[cross])
    expect(at('two')[cross]).toBeLessThan(at('alone')[cross])
    expect(at('left')[cross]).toBeLessThan(at('right')[cross])
    for (const edge of graph.edges) expect(at(edge.from)[axis]).toBeLessThan(at(edge.to)[axis])
    for (const [i, a] of nodes.entries()) {
      for (const b of nodes.slice(i + 1)) {
        expect(a.x + measure(a.id).width <= b.x || b.x + measure(b.id).width <= a.x ||
          a.y + measure(a.id).height <= b.y || b.y + measure(b.id).height <= a.y).toBe(true)
      }
    }
    const canvas = toGraph({ nodes, edges: graph.edges })
    const saved = fromGraph(canvas.nodes, canvas.edges)
    expect(saved.edges).toMatchObject(graph.edges.map(({ from, to }) => ({ from, to })))
    expect(saved.edges[2]?.fromPort).toBe('false')
    expect(saved.edges[5]?.toPort).toBe('input2')
    expect(layoutGraph(saved, axis, measure)).toEqual(saved.nodes)
    expect(toGraph(saved).nodes.map(n => n.position)).toEqual(nodes.map(({ x, y }) => ({ x, y })))
  })

  it('leaves empty and note-only drafts untouched', () => {
    const flow = create(FlowSchema)
    expect(layoutGraph(flow)).toEqual([])
    const notes = create(FlowSchema, { nodes: [{ id: 'note', type: 'core.note', x: -50 }] })
    expect(layoutGraph(notes)).toEqual(notes.nodes)
  })

  it('discards redo after a new edit and does not record duplicate states', () => {
    const history = new EditorHistory()
    history.record('start')
    history.record('edited')
    history.record('edited')
    expect(history.undo()).toBe('start')
    expect(history.redo()).toBe('edited')
    expect(history.undo()).toBe('start')
    history.record('different')
    expect(history.redo()).toBeUndefined()
    expect(history.undo()).toBe('start')
    history.record('renamed', { from: 'a', to: 'b' })
    history.record('renamed')
    expect(history.idChange('undo')).toEqual({ from: 'b', to: 'a' })
    expect(history.idChange('redo')).toBeUndefined()
    expect(history.undo()).toBe('start')
    expect(history.idChange('undo')).toBeUndefined()
    expect(history.idChange('redo')).toEqual({ from: 'a', to: 'b' })
  })

  it('preserves selected connections, references, pins, and disabled nodes through the clipboard', () => {
    const graph = create(FlowSchema, {
      nodes: [
        { id: 'start', type: 'trigger.start', pinDataJson: '{"main":[{"id":1}]}' },
        { id: 'target', type: 'core.set', configJson: `{"test":"{{ $('start').id }}"}`, disabled: true },
        { id: 'other', type: 'core.noop' },
      ],
      edges: [{ from: 'start', to: 'target' }, { from: 'start', to: 'other' }],
    })
    const selection = copyGraph(graph, new Set(['start', 'target']))
    const clipboard = toJsonString(FlowSchema, create(FlowSchema, selection))
    const copy = duplicateGraph(fromJsonString(FlowSchema, clipboard), graph.nodes.map((node) => node.id))
    const [start, target] = copy.nodes
    expect(start?.id).not.toBe('start')
    expect(start?.pinDataJson).toBe(graph.nodes[0]?.pinDataJson)
    expect(target?.configJson).toContain(`$('${start?.id}')`)
    expect(target?.disabled).toBe(true)
    expect(copy.edges).toMatchObject([{ from: start?.id, to: target?.id }])
    const laidOut = layoutGraph(graph)
    expect(laidOut.find((node) => node.id === 'target')?.x).toBeGreaterThan(laidOut[0]?.x ?? 0)
  })

  it('only blocks a deletion batch when it would remove every existing trigger', () => {
    expect(preservesTrigger(['start'], ['start'])).toBe(false)
    expect(preservesTrigger(['start', 'cron'], ['start', 'cron', 'step'])).toBe(false)
    expect(preservesTrigger(['start', 'cron'], ['cron', 'step'])).toBe(true)
    expect(preservesTrigger(['start'], [])).toBe(true)
    expect(preservesTrigger([], ['step'])).toBe(true)
  })

  it('uses bracket paths for non-identifier fields and array indices', () => {
    expect(dataFields([{ 'order details': [{ total: 3 }] }]).map(({ path }) => path)).toEqual([
      '$json["order details"]', '$json["order details"][0]', '$json["order details"][0].total',
    ])
  })

  it('only offers plain paths for arrays that can be addressed with dotted segments', () => {
    const fields = dataFields([{ url: [{ 'xhtml:link': [], 'key.with.dots': [], loc: '/one' }] }])
    expect(fields.map(({ path, arrayPath }) => [path, arrayPath])).toEqual([
      ['$json.url', 'url'],
      ['$json.url[0]', undefined],
      ['$json.url[0]["xhtml:link"]', 'url.0.xhtml:link'],
      ['$json.url[0]["key.with.dots"]', undefined],
      ['$json.url[0].loc', undefined],
    ])
  })

  it('offers plain paths for objects separately from arrays', () => {
    const fields = dataFields([{ data: { models: { 'sage-v1.4': { limits: {} } }, list: [] } }])
    expect(fields.map(({ path, arrayPath, objectPath }) => [path, arrayPath, objectPath])).toEqual([
      ['$json.data', undefined, 'data'],
      ['$json.data.models', undefined, 'data.models'],
      ['$json.data.models["sage-v1.4"]', undefined, undefined],
      ['$json.data.models["sage-v1.4"].limits', undefined, undefined],
      ['$json.data.list', 'data.list', undefined],
    ])
  })

  it('previews the first occurrence of each field on the page without changing its path or type', () => {
    const items = [
      { customer: { active: false, note: '' }, orders: [0] },
      { customer: { active: 'yes', id: null }, orders: [42] },
    ]
    const fields = dataFields(items, true)
    expect(fields.map(({ path, type, preview }) => [path, type, preview])).toEqual([
      ['$json.customer', 'object', 'Object (2 keys)'],
      ['$json.customer.active', 'boolean', 'false'],
      ['$json.customer.note', 'string', '""'],
      ['$json.orders', 'array', 'Array (1 item)'],
      ['$json.orders[0]', 'number', '0'],
      ['$json.customer.id', 'null', 'null'],
    ])
    expect(dataFields(items)).toEqual(fields.map((field) => {
      const plain = { ...field }
      delete plain.preview
      return plain
    }))
  })

  it('bounds quoted previews without cutting an escape sequence or Unicode character', () => {
    const [escaped, unicode, exactFit, overLimit] = dataFields([{
      escaped: '\n'.repeat(100),
      unicode: 'a'.repeat(76) + '😀😀',
      exactFit: 'a'.repeat(78),
      overLimit: 'a'.repeat(79),
    }], true)
    expect(escaped?.preview).toBe(`"${'\\n'.repeat(38)}…"`)
    expect(unicode?.preview).toBe(`"${'a'.repeat(76)}…"`)
    expect(exactFit?.preview).toBe(`"${'a'.repeat(78)}"`)
    expect(overLimit?.preview).toBe(`"${'a'.repeat(77)}…"`)
  })
})
