import { create } from '@bufbuild/protobuf'
import { describe, expect, it } from 'vitest'
import { FlowSchema, FlowSettingsSchema, NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import { executeFlow, extractBody, extractLoop, inlineSubflow, wrapLoop } from './itemLoop'
import { toGraph, fromGraph } from './convert'
import { changeMode, loopFields, preset } from './iteration'
import { duplicateGraph } from './editorCommands'

const trigger = create(NodeTypeSchema, { type: 'trigger.subflow', behaviorVersion: 1 })
const execute = create(NodeTypeSchema, { type: executeFlow, behaviorVersion: 2 })
const ids = new Set(['check', 'request'])
function fixture() {
  return create(FlowSchema, {
    name: 'Prices',
    nodes: [
      { id: 'start', type: 'trigger.manual' },
      { id: 'check', type: 'core.set', configJson: JSON.stringify({ value: "{{ $('request').id }}" }) },
      { id: 'request', type: 'core.http', x: 300, behaviorVersion: 1 },
      { id: 'end', type: 'core.log' },
    ],
    edges: [{ from: 'start', to: 'request' }, { from: 'request', to: 'check' }, { from: 'check', to: 'end' }],
  })
}

describe('Loop over items', () => {
  it('keeps the original time zone preference when extracting a chain or loop body', () => {
    for (const timezone of ['tenant', 'Europe/Berlin', 'UTC', undefined]) {
      const parent = fixture()
      parent.settings = create(FlowSettingsSchema, { timezone, tags: ['parent'] })
      const chain = extractLoop(parent, ids, trigger, execute)
      const loop = wrapLoop(parent, ids, create(NodeTypeSchema, { type: 'core.loop' }))
      const body = extractBody(loop, 'loop1', ids, trigger, execute)
      for (const { child } of [chain, body]) {
        expect(child.settings).toMatchObject({ timezone: timezone ?? 'UTC', tags: [] })
      }
    }
  })

  it('explains how to use Row Exists in a loop', () => {
    const flow = fixture()
    const check = flow.nodes.find(n => n.id === 'check')
    if (!check) throw Error('missing step')
    check.type = 'core.internal_table'
    const loop = create(NodeTypeSchema, { type: 'core.loop' })
    check.configJson = JSON.stringify({ operation: 'exists' })
    expect(() => wrapLoop(flow, ids, loop)).toThrow('Set Output to Filter')
    check.configJson = JSON.stringify({ operation: 'exists', existsOutput: 'filter' })
    expect(wrapLoop(flow, ids, loop).nodes[0]?.type).toBe('core.loop')
  })

  it('names the step or connection that cannot be wrapped', () => {
    const loop = create(NodeTypeSchema, { type: 'core.loop' })
    const wrap = (selection: string[], edges: { from: string; to: string; fromPort?: string; toPort?: string }[] = []) => {
      const flow = fixture()
      flow.nodes.forEach(n => { if (n.id === 'check') n.name = 'Check price' })
      flow.edges.push(...create(FlowSchema, { edges }).edges)
      return () => wrapLoop(flow, new Set(selection), loop)
    }
    expect(wrap(['start', 'request'])).toThrow('Deselect “start”')
    expect(wrap(['request', 'check'], [{ from: 'check', to: 'end', fromPort: 'false' }]))
      .toThrow('“Check price” connects to “end” through its “false” output')
    expect(wrap(['request', 'check'], [{ from: 'request', to: 'check', toPort: 'input2' }]))
      .toThrow('“request” connects to the “input2” input of “Check price”')
    expect(wrap(['request', 'check'], [{ from: 'request', to: 'end' }])).toThrow('“request” connects to several steps')
    expect(wrap(['request', 'check'], [{ from: 'start', to: 'check' }])).toThrow('“Check price” has several incoming')
    expect(wrap(['request', 'end'])).toThrow('“request” and “end” are not connected')
    expect(wrap(['request', 'check'], [{ from: 'request', to: 'start', fromPort: 'body' }])).not.toThrow()
    expect(wrap(['request', 'check'], [{ from: 'request', to: 'check', fromPort: 'body' }])).toThrow('Select “request” without')
    expect(wrap(['request', 'check', 'end'])).not.toThrow()
  })

  it('limits targets to query inputs and nested GraphQL variables', () => {
    const data = { disabled: false, type: 'core.http', config: { query: [{ name: 'after', value: '' }], credential: 'hidden' } }
    expect(preset('request', data, ['main'])?.targets).toEqual(['query.after'])
    expect(preset('request', { ...data, type: 'integration.graphql', config: {
      body: JSON.stringify({ query: 'query', variables: { page: { cursor: null } } }),
    } }, ['main'])?.targets).toEqual(['variables.page.cursor'])
    const source = { ...data, type: 'core.internal_table', config: { pagination: true } }
    expect(preset('request', source, ['main'])).toBeUndefined()
    const config = changeMode({}, 'pagination', preset('request', source, ['main', 'page']))
    expect(config).toMatchObject({ target: 'cursor', source: 'request', maxIterations: 1000, output: 'summary' })
    expect(loopFields([{ name: 'batchSize', type: 'number', label: 'Size' }], config)).toEqual([])
    const flow = wrapLoop(fixture(), ids, create(NodeTypeSchema, { type: 'core.loop', behaviorVersion: 2 }))
    const frame = flow.nodes[0]
    if (!frame) throw Error('missing frame')
    frame.configJson = JSON.stringify(config)
    expect(() => extractBody(flow, frame.id, ids, trigger, execute)).toThrow('For each')
    const copy = duplicateGraph(flow, flow.nodes.map(n => n.id))
    expect(JSON.parse(copy.nodes[0]?.configJson ?? '{}').source).toBe(copy.nodes.find(n => n.type === 'core.http')?.id)
  })
  it('keeps the default trigger when the second trigger is grouped and collapsed', () => {
    const flow = create(FlowSchema, { nodes: [
      { id: 'group', type: 'core.group', configJson: '{"members":["second"],"collapsed":true}' },
      { id: 'first', type: 'trigger.start' },
      { id: 'second', type: 'trigger.start' },
    ] })
    const graph = toGraph(flow)
    expect(graph.nodes.find(n => n.id === 'second')?.hidden).toBe(true)
    expect(fromGraph(graph.nodes, graph.edges).nodes.map(n => n.id)).toEqual(['group', 'first', 'second'])
  })

  it('round-trips an extracted body without adding another batching level', () => {
    const loop = create(NodeTypeSchema, { type: 'core.loop' })
    const parent = wrapLoop(fixture(), ids, loop)
    const plan = extractBody(parent, 'loop1', ids, trigger, execute)
    plan.child.id = 'child'
    const restored = inlineSubflow(plan.replace('child'), plan.loopId, plan.child, loop)
    const graph = toGraph(restored)
    expect(graph.nodes.filter(n => n.data.type === loop.type)).toHaveLength(1)
    expect(graph.nodes.filter(n => n.parentId === 'loop1').map(n => n.data.type)).toEqual(['core.http', 'core.set'])
    expect(graph.nodes.find(n => n.data.type === 'core.set')?.data.config.value).toContain("$('http1')")
  })

  it('keeps nested steps on the parent and routes Done to the original successor', () => {
    const loop = create(NodeTypeSchema, { type: 'core.loop' })
    const outer = wrapLoop(fixture(), ids, loop)
    const nested = wrapLoop(outer, new Set(['request']), loop)
    const graph = toGraph(nested)
    expect(graph.nodes.find(n => n.id === 'request')?.parentId).toBe('loop2')
    expect(graph.nodes.find(n => n.id === 'loop2')?.parentId).toBe('loop1')
    expect(fromGraph(graph.nodes, graph.edges).edges).toContainEqual(expect.objectContaining({ from: 'loop1', to: 'end' }))
  })

  it('keeps internal references and only rewires the parent on replacement', () => {
    const parent = fixture()
    const plan = extractLoop(parent, ids, trigger, execute)
    expect(plan.steps).toBe('request → check')
    expect(plan.child.edges.map(e => [e.from, e.to])).toEqual([['subflow1', 'request'], ['request', 'check']])
    const changed = plan.replace('child')
    expect(parent).toEqual(fixture())
    expect(changed.edges.map(e => [e.from, e.to])).toEqual([['start', plan.loopId], [plan.loopId, 'end']])
    expect(changed.nodes.at(-1)).toMatchObject({ type: executeFlow, behaviorVersion: 2, x: 300 })
    expect(changed.nodes.at(-1)?.configJson).toContain('"flowId":"child"')
  })

  it('rejects branches, crossing references and mapped exits', () => {
    const graph = fixture()
    graph.edges.push(...create(FlowSchema, { edges: [{ from: 'request', to: 'end' }] }).edges)
    expect(() => extractLoop(graph, ids, trigger, execute)).toThrow(/branches/)
    for (const expression of ['{{ $("start").id }}', "{{ $('start').id }}", '{{ $json.id }}']) {
      const graph = fixture()
      const target = graph.nodes.find(n => n.id === (expression.includes('$json') ? 'end' : 'request'))
      if (!target) throw new Error('Missing fixture node')
      target.configJson = JSON.stringify({ value: expression })
      expect(() => extractLoop(graph, ids, trigger, execute)).toThrow(/reference|remap/)
    }
  })
})
