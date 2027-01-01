import { create } from '@bufbuild/protobuf'
import { describe, expect, it } from 'vitest'
import { FlowSchema, FlowSettingsSchema, NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import { executeFlow, extractBody, extractLoop, inlineSubflow, wrapLoop } from './itemLoop'
import { toGraph, fromGraph } from './convert'
import { changeMode, loopFields, preset } from './iteration'
import { duplicateGraph } from './editorCommands'
import { extractStep } from './extractStep'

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

describe('Extract one step', () => {
  const type = create(NodeTypeSchema, { type: 'core.http', inputs: ['main'], outputs: ['main'] })
  const config = { credential: 'saved-connection', url: 'https://example.test/{{ $json.id }}' }
  function graph() {
    return create(FlowSchema, {
      id: 'parent', name: 'Orders', settings: { timezone: 'tenant', tags: ['private'] },
      nodes: [
        { id: 'executeFlow1', type: 'core.if' },
        { id: 'subflow1', type: type.type, name: 'Normalize', x: 120, y: 80, configJson: JSON.stringify(config),
          settings: { retry: { maxAttempts: 3 }, timeoutMs: 2000 }, pinDataJson: '{"main":[{"id":7}]}' },
        { id: 'merge', type: 'core.merge' },
        { id: 'save', type: 'core.set', configJson: JSON.stringify({ value: '{{ $json.id }}: {{ $input.length }}' }) },
      ],
      edges: [
        { from: 'executeFlow1', fromPort: 'true', to: 'subflow1' },
        { from: 'subflow1', to: 'merge', toPort: 'input2' },
        { from: 'merge', to: 'save' },
      ],
    })
  }
  const extract = (parent: ReturnType<typeof graph>) => extractStep(parent, 'subflow1', type, trigger, execute)
  it('moves a legacy step once and leaves settings, pins and neighboring ports in the right flow', () => {
    const parent = graph()
    const plan = extract(parent)
    expect(plan.pinned).toBe(true)
    expect(plan.child).toMatchObject({
      name: 'Normalize', settings: { timezone: 'tenant', tags: [] },
      nodes: [
        { id: 'subflow2', type: trigger.type, behaviorVersion: 1 },
        { ...parent.nodes[1], pinDataJson: '' },
      ],
      edges: [{ from: 'subflow2', to: 'subflow1' }],
    })
    const result = plan.replace('child')
    const call = result.nodes[1]
    expect(call).toMatchObject({ id: 'executeFlow2', type: executeFlow, behaviorVersion: 2, x: 120, y: 80, pinDataJson: '' })
    expect(call?.settings).toBeUndefined()
    expect(JSON.parse(call?.configJson ?? '{}')).toEqual({ flowId: 'child', mode: 'once', wait: true })
    expect(result.edges).toEqual([
      { ...parent.edges[0], to: 'executeFlow2' }, { ...parent.edges[1], from: 'executeFlow2' }, parent.edges[2],
    ])
    expect(result.nodes[3]).toEqual(parent.nodes[3])
    expect(parent).toEqual(graph())
  })

  it('checks configured outputs even without an exit and preserves versioned plugin identity', () => {
    const plugin = create(NodeTypeSchema, { ...type, type: 'plugin.normalize@1.2.3', dynamicOutputs: true })
    const step = { id: 'step', type: plugin.type, behaviorVersion: 4 }
    const parent = create(FlowSchema, { nodes: [{ id: 'start', type: 'trigger.start' }, step], edges: [{ from: 'start', to: 'step' }] })
    const plan = (ports?: string[]) => extractStep(parent, 'step', plugin, trigger, execute, ports)
    expect(() => plan()).toThrow(/ports/)
    expect(() => plan(['main', 'page'])).toThrow(/ports/)
    expect(plan(['main']).child.nodes[1]).toMatchObject(step)
    expect(plan(['main']).replace('child').edges).toHaveLength(1)
  })

  it.each([
    ['subflow1', '{{ $("executeFlow1").linked().json.id }}'],
    ['save', "before {{ $( 'subflow1' ).item.id }} after"],
    ['save', '{{ $("subflow\\u0031").item.id }}'],
    ['save', '{{ $(( "subflow1" )).item.id }}'],
    ['subflow1', '{{ $run.input }}'],
    ['subflow1', '{{ $vars.counter }}'],
  ])('blocks %s reading %s across flows', (id, value) => {
    const parent = graph()
    const node = parent.nodes.find(n => n.id === id)
    if (!node) throw Error('Missing fixture')
    node.configJson = JSON.stringify({ nested: [{ value }] })
    const before = structuredClone(parent)
    expect(() => extract(parent)).toThrow(/nested\.0\.value/)
    expect(parent).toEqual(before)
  })

  it('ignores examples, quoted strings, code, literal mapping values and notes', () => {
    const parent = graph()
    const example = '{{ $("subflow1").item.id }}'
    parent.nodes.push(...create(FlowSchema, { nodes: [
      { id: 'note', type: 'core.note', configJson: JSON.stringify({ text: example }) },
      { id: 'code', type: 'core.code', configJson: JSON.stringify({ source: example }) },
      { id: 'map', type: 'core.mapFields', configJson: JSON.stringify({ literal: example, fallback: example }) },
      { id: 'log', type: 'core.log', configJson: JSON.stringify({ text: `$("subflow1") {{ "$('subflow1')" }}` }) },
    ] }).nodes)
    expect(() => extract(parent)).not.toThrow()
  })

  it.each([
    ['core.deduplicate', { scope: 'acrossRuns' }], ['ai.agent', { sessionKey: 'saved' }],
    ['core.stack', {}], ['core.variable', {}], ['core.respond', {}],
  ] as const)('keeps %s in its original flow', (kind, config) => {
    const parent = graph()
    const node = parent.nodes[1]
    if (!node) throw Error('Missing fixture')
    node.type = kind
    node.configJson = JSON.stringify(config)
    expect(() => extractStep(parent, node.id, create(NodeTypeSchema, { ...type, type: kind }), trigger, execute)).toThrow(/current flow/)
  })

  it('rejects disconnected, branching, error-wired, disabled and framed steps', () => {
    const parent = graph()
    const edge = parent.edges[1]
    const step = parent.nodes[1]
    if (!step || !edge) throw Error('Missing fixture')
    parent.edges.shift()
    expect(() => extract(parent)).toThrow(/Normalize/)
    parent.edges = graph().edges
    parent.edges.push(edge)
    expect(() => extract(parent)).toThrow(/Normalize/)
    parent.edges.splice(1, 1)
    edge.fromPort = 'error'
    expect(() => extract(parent)).toThrow(/error/)
    parent.edges = graph().edges
    step.disabled = true
    expect(() => extract(parent)).toThrow(/enabled/)
    step.disabled = false
    parent.nodes.push(...create(FlowSchema, { nodes: [{ id: 'group', type: 'core.group', configJson: '{"members":["subflow1"]}' }] }).nodes)
    expect(() => extract(parent)).toThrow(/groups/)
  })
})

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

  it.each([['core.internal_table', 'Row Exists'], ['core.kvStore', 'Key Exists']])('explains how to filter with %s in a loop', (type, operation) => {
    const flow = fixture()
    const check = flow.nodes.find(n => n.id === 'check')
    if (!check) throw Error('missing step')
    check.type = type
    const loop = create(NodeTypeSchema, { type: 'core.loop' })
    check.configJson = JSON.stringify({ operation: 'exists' })
    expect(() => wrapLoop(flow, ids, loop)).toThrow(`Set Output to Filter to use ${operation}`)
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
