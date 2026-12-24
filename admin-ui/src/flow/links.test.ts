import { create } from '@bufbuild/protobuf'
import { describe, expect, it } from 'vitest'

import { FlowSchema, NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'

import { insertionPorts } from './connections'
import { fromGraph, graphEdge, toGraph } from './convert'
import { copyGraph, duplicateGraph } from './editorCommands'
import { wrapLoop } from './itemLoop'
import { isLink, leadsTo, linkAllowed, linkPeers, linkWire, unpairedLinks, withPeers } from './links'
import { canProvide } from './nodeSearch'
import { quickAddConnection } from './quickAdd'
import { replacementChoices, replacementEdges } from './replaceNode'

const type = (id: string, more = {}) => create(NodeTypeSchema, { type: id, displayName: id, inputs: ['main'], outputs: ['main'], ...more })
const out = type('core.linkOut')
const into = type('core.linkIn')
const noop = type('core.noop')
const merge = type('core.merge', { inputs: ['input1', 'input2'] })
const kinds: Record<string, string> = {
  a: 'core.if', c: 'core.noop', b: 'core.merge', out: 'core.linkOut', out2: 'core.linkOut', in: 'core.linkIn', in2: 'core.linkIn',
}
const kind = (id: string) => kinds[id]
const wire = (from: string, to: string) => graphEdge(from, 'main', to, 'main')

describe('links', () => {
  it('converts a named-port wire in place and keeps both ports through save', () => {
    const edge = graphEdge('a', 'false', 'b', 'input2')
    const first = graphEdge('a', 'true', 'b', 'input1')
    const last = wire('a', 'c')
    const result = linkWire([first, edge, last], edge, { out: 'out', in: 'in' }, ['true', 'false'], merge, {}, kind) ?? []
    expect(fromGraph([], result).edges).toMatchObject([
      { from: 'a', fromPort: 'true', to: 'b', toPort: 'input1' },
      { from: 'a', fromPort: 'false', to: 'out', toPort: '' },
      { from: 'out', fromPort: '', to: 'in', toPort: '' },
      { from: 'in', fromPort: '', to: 'b', toPort: 'input2' },
      { from: 'a', fromPort: '', to: 'c', toPort: '' },
    ])
    expect(linkWire([first], edge, { out: 'out', in: 'in' }, ['true', 'false'], merge, {}, kind)).toBeUndefined()
    expect(linkWire([edge], edge, { out: 'out', in: 'in' }, ['true'], merge, {}, kind)).toBeUndefined()
    const pair = wire('out', 'in')
    expect(linkWire([pair], pair, { out: 'x', in: 'y' }, ['main'], into, {}, kind)).toBeUndefined()
  })

  it('allows only a Link Out to reach a Link In', () => {
    expect(linkAllowed(wire('out', 'in'), kind)).toBe(true)
    expect(linkAllowed(wire('a', 'out'), kind)).toBe(true)
    expect(linkAllowed(wire('in', 'out'), kind)).toBe(true)
    expect(linkAllowed(wire('out', 'c'), kind)).toBe(false)
    expect(linkAllowed(wire('a', 'in'), kind)).toBe(false)
    expect(linkAllowed(graphEdge('out', 'error', 'in', 'main'), kind)).toBe(false)
    expect(isLink(wire('in', 'out'), kind)).toBe(false)
  })

  it('changes only the pairings of one end and keeps the saved order', () => {
    const edges = [wire('a', 'out'), wire('out', 'in'), wire('out2', 'in'), wire('in', 'c')]
    const added = withPeers('out', 'out', ['in2', 'in'], edges, kind)
    expect(added.map(e => e.id)).toEqual([...edges.map(e => e.id), wire('out', 'in2').id])
    expect(added.slice(0, 4).every((e, i) => e === edges[i])).toBe(true)
    expect(linkPeers('out', 'out', added)).toEqual(['in', 'in2'])
    const removed = withPeers('in', 'in', ['out2'], edges, kind)
    expect(removed).toEqual([edges[0], edges[2], edges[3]])
  })

  it('names unpaired ends and finds cycles through a pair', () => {
    const { nodes, edges } = toGraph(create(FlowSchema, {
      nodes: ['out', 'in', 'in2'].map(id => ({ id, type: kinds[id] })), edges: [{ from: 'out', to: 'in' }],
    }))
    expect([...unpairedLinks(nodes, edges)]).toEqual([['in2', 'Link In `in2` needs at least one Link Out source.']])
    expect([...unpairedLinks(nodes, []).keys()]).toEqual(['out', 'in', 'in2'])
    expect(leadsTo('in', 'out', [wire('in', 'c'), wire('c', 'out')])).toBe(true)
    expect(leadsTo('in', 'out', [wire('out', 'in'), wire('in', 'c')])).toBe(false)
  })

  it('offers neither end where it would need a wire on its paired side', () => {
    expect(insertionPorts(out, {})).toBeUndefined()
    expect(insertionPorts(into, {})).toBeUndefined()
    expect([canProvide(out, 'input'), canProvide(out, 'output'), canProvide(out, 'both')]).toEqual([true, false, false])
    expect([canProvide(into, 'input'), canProvide(into, 'output'), canProvide(into, 'both')]).toEqual([false, true, false])
    expect(quickAddConnection(into, {}, 'x', { nodeId: 'a', port: 'main', side: 'source' })).toBeUndefined()
    expect(quickAddConnection(out, {}, 'x', { nodeId: 'a', port: 'main', side: 'source' })).toBeDefined()
    expect(replacementChoices([out, into, noop], 'core.set', false, true)).toEqual([noop])
  })

  it('rechecks endpoint kinds when a replacement keeps the port names', () => {
    const edges = [wire('a', 'c'), wire('c', 'b')]
    const swapped = (id: string) => id === 'c' ? 'core.linkOut' : kinds[id]
    const { kept, lost } = replacementEdges('c', edges, ['main'], ['main'], ['main'], e => linkAllowed(e, swapped))
    expect(kept).toEqual([edges[0]])
    expect(lost).toEqual([edges[1]])
  })

  it('remaps a copied pair and leaves a single copied end unpaired', () => {
    const graph = create(FlowSchema, {
      nodes: [{ id: 'out', type: 'core.linkOut' }, { id: 'in', type: 'core.linkIn' }], edges: [{ from: 'out', to: 'in' }],
    })
    const copy = (ids: string[]) => toGraph(duplicateGraph(copyGraph(graph, new Set(ids)), ['out', 'in']))
    const both = copy(['out', 'in'])
    expect(both.edges).toMatchObject([{ source: 'linkOut1', target: 'linkIn1' }])
    const one = copy(['out'])
    expect([...unpairedLinks(one.nodes, one.edges).keys()]).toEqual(['linkOut1'])
  })

  it('does not put a loop boundary through a pair', () => {
    const graph = create(FlowSchema, {
      nodes: [{ id: 'a', type: 'core.noop' }, { id: 'out', type: 'core.linkOut' }, { id: 'in', type: 'core.linkIn' }, { id: 'c', type: 'core.noop' }],
      edges: [{ from: 'a', to: 'out' }, { from: 'out', to: 'in' }, { from: 'in', to: 'c' }],
    })
    const loop = type('core.loop')
    expect(() => wrapLoop(graph, new Set(['out']), loop)).toThrow('both ends')
    expect(() => wrapLoop(graph, new Set(['in', 'c']), loop)).toThrow('both ends')
    expect(wrapLoop(graph, new Set(['out', 'in']), loop).edges).toHaveLength(4)
  })
})
