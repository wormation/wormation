import { create } from '@bufbuild/protobuf'
import { describe, expect, it } from 'vitest'

import { FlowSchema, NodeSettingsSchema, NodeTypeSchema, OnError } from '@/gen/wormation/v1/flow_pb'

import { fromGraph, nextNodeId, toGraph } from './convert'
import { bypassPort, defaultConfig, fields, isVisible, outputPorts, portLabel, type Field } from './schema'

describe('flow conversion', () => {
  it('uses the selected resource’s operation and its declared default for compound conditions', () => {
    const all: Field[] = [
      { name: 'resource', label: '', type: 'select', default: 'task' },
      { name: 'operation', label: '', type: 'select', default: 'read', showIf: { resource: ['task'] } },
      { name: 'teamOperation', label: '', type: 'select', default: 'list', showIf: { resource: ['team'] } },
    ]
    const field: Field = { name: 'target', label: '', type: 'string', showIf: { resourceAction: ['task.read', 'team.add'] } }
    expect(isVisible(field, {}, all)).toBe(true)
    expect(isVisible(field, { resource: 'team', operation: 'read' }, all)).toBe(false)
    expect(isVisible(field, { resource: 'team', teamOperation: 'add' }, all)).toBe(true)
    expect(isVisible(field, {}, [...all, { name: 'resourceAction', label: '', type: 'string' }])).toBe(false)
  })

  it('preserves implicit legacy nodes, explicit versions and qualified artifacts independently', () => {
    const flow = create(FlowSchema, { nodes: [
      { id: 'legacy', type: 'core.log' },
      { id: 'pinned', type: 'core.log', behaviorVersion: 1 },
      { id: 'current', type: 'core.log', behaviorVersion: 2 },
      { id: 'guest', type: `tenantpkg.sample.example.transform@1.2.0:${'a'.repeat(64)}` },
    ] })
    const graph = toGraph(flow)
    graph.nodes[0].position.x = 5
    const saved = fromGraph(graph.nodes, graph.edges)
    expect(saved.nodes.map(n => n.behaviorVersion)).toEqual([undefined, 1, 2, undefined])
    expect(saved.nodes[3].type).toBe(flow.nodes[3].type)
  })
  it('keeps auto height implicit and preserves all note overrides', () => {
    const configs = [{ text: 'old' }, { kind: 'todo', color: '#AABBCC', width: 423, height: 190, fontSize: 'lg', showTitle: false, text: '- [x] Done' }]
    const flow = create(FlowSchema, { nodes: configs.map((config, i) => ({ id: String(i), type: 'core.note', configJson: JSON.stringify(config) })) })
    const { nodes } = toGraph(flow)
    expect(nodes.map(n => [n.width, n.height])).toEqual([[200, undefined], [423, 190]])
    expect(fromGraph(nodes, []).nodes).toEqual(flow.nodes)
  })
  it('round-trips nodes, config and ports', () => {
    const flow = create(FlowSchema, {
      name: 'demo',
      nodes: [
        { id: 'a', type: 'core.if', configJson: '{"conditions":{}}', x: 10, y: 20, disabled: true },
        { id: 'b', type: 'core.merge', x: 10, y: 120 },
      ],
      edges: [{ from: 'a', to: 'b', fromPort: 'true', toPort: 'input2' }, { from: 'a', to: 'b', fromPort: 'false', toPort: 'input1' }],
    })
    const { nodes, edges } = toGraph(flow)
    expect(nodes[0].data?.config).toEqual({ conditions: {} })
    expect(nodes.map((n) => n.data?.disabled)).toEqual([true, false])
    expect(edges[0]).toMatchObject({ sourceHandle: 'true', targetHandle: 'input2' })
    const back = fromGraph(nodes, edges)
    expect(back.nodes.map((n) => n.disabled)).toEqual([true, false])
    expect(back.nodes.map((n) => [n.id, n.type, n.configJson, n.x, n.y])).toEqual([
      ['a', 'core.if', '{"conditions":{}}', 10, 20],
      ['b', 'core.merge', '', 10, 120],
    ])
    expect(back.edges.map((e) => [e.from, e.fromPort, e.to, e.toPort])).toEqual([
      ['a', 'true', 'b', 'input2'],
      ['a', 'false', 'b', 'input1'],
    ])
  })

  it('maps main ports to empty strings on the wire', () => {
    const { nodes, edges } = toGraph(create(FlowSchema, { nodes: [{ id: 'a' }, { id: 'b' }], edges: [{ from: 'a', to: 'b' }] }))
    expect(edges[0]).toMatchObject({ sourceHandle: 'main', targetHandle: 'main' })
    expect(fromGraph(nodes, edges).edges[0]).toMatchObject({ fromPort: '', toPort: '' })
  })

  it('generates readable unique ids', () => {
    expect(nextNodeId('core.http', ['http1', 'http2'])).toBe('http3')
    expect(nextNodeId('trigger.start', [])).toBe('start1')
  })
})

describe('node schema helpers', () => {
  const switchType = create(NodeTypeSchema, { type: 'core.switch', inputs: ['main'], dynamicOutputs: true })

  it('derives switch outputs from rules', () => {
    const config = { rules: [{ name: 'Small' }, {}], fallback: true }
    expect(outputPorts(switchType, config)).toEqual(['0', '1', 'fallback'])
    expect(portLabel('0', config)).toBe('Small')
    expect(portLabel('1', config)).toBe('Rule 2')
    expect(portLabel('input1', {})).toBe('Input 1')
  })

  it('round-trips empty-success settings and adds main without replacing named ports', () => {
    const config = { rules: [{}] }
    const settings = create(NodeSettingsSchema, { emitEmptySuccess: true, onError: OnError.ERROR_OUTPUT })
    const flow = create(FlowSchema, {
      nodes: [{ id: 'switch', type: 'core.switch', configJson: JSON.stringify(config), settings }],
    })
    const { nodes, edges } = toGraph(flow)
    const saved = fromGraph(nodes, edges).nodes[0].settings
    expect(saved).toEqual(settings)
    expect(outputPorts(switchType, config, saved)).toEqual(['0', 'main', 'error'])
    expect(outputPorts(switchType, config)).toEqual(['0'])
    expect(bypassPort(switchType, config)).toBe('0')
    const standardNode = create(NodeTypeSchema, { outputs: ['main'] })
    expect(outputPorts(standardNode, {}, saved)).toEqual(['main', 'error'])
  })

  it('keeps approval decisions keyed through label changes and never bypasses the reviewer', () => {
    const outputs = ['approved', 'rejected', 'timeout']
    const v1 = create(NodeTypeSchema, { type: 'core.approval', inputs: ['main'], outputs })
    const v2 = create(NodeTypeSchema, { ...v1, behaviorVersion: 2, dynamicOutputs: true })
    const outcomes = [{ key: 'send_back', label: 'Return' }, { key: 'escalate', label: 'Escalate' }]
    const config = { review: { outcomes } }
    expect(outputPorts(v1, config)).toEqual(outputs)
    expect(outputPorts(v2, config)).toEqual(['approved', 'rejected', 'send_back', 'escalate', 'timeout'])
    outcomes[0].label = 'Revise'
    outcomes.reverse()
    expect(outputPorts(v2, config)).toEqual(['approved', 'rejected', 'escalate', 'send_back', 'timeout'])
    for (const type of [v1, v2]) expect(bypassPort(type, config)).toBeUndefined()
  })

  it('chooses a single declared pass-through output', () => {
    const plugin = create(NodeTypeSchema, { inputs: ['main'], dynamicOutputs: true })
    expect(bypassPort(plugin, {})).toBeUndefined()
    expect(bypassPort(plugin, {}, ['error'])).toBeUndefined()
    expect(bypassPort(plugin, {}, ['error', 'first', 'second'])).toBe('first')
    expect(bypassPort(plugin, {}, ['first', 'main'])).toBe('main')
    expect(bypassPort(switchType, { rules: [{}, {}], fallback: true })).toBe('0')
    expect(bypassPort(switchType, {})).toBeUndefined()
    expect(bypassPort(create(NodeTypeSchema, { trigger: true, outputs: ['main'] }), {})).toBeUndefined()
  })

  it('applies defaults and showIf', () => {
    const http = create(NodeTypeSchema, {
      configSchemaJson: JSON.stringify({
        fields: [
          { name: 'bodyType', type: 'select', default: 'none' },
          { name: 'body', type: 'code', showIf: { bodyType: ['json'] } },
        ],
      }),
    })
    expect(defaultConfig(http)).toEqual({ bodyType: 'none' })
    const body = { name: 'body', label: '', type: 'code' as const, showIf: { bodyType: ['json'] } }
    expect(isVisible(body, {}, [{ name: 'bodyType', label: '', type: 'select', default: 'none' }])).toBe(false)
    expect(isVisible(body, { bodyType: 'json' }, [])).toBe(true)
  })

  it('only enables direct SQL and the page port for the applicable database configurations', () => {
    const database = create(NodeTypeSchema, {
      type: 'integration.postgres',
      outputs: ['main'],
      dynamicOutputs: true,
      configSchemaJson: JSON.stringify({ fields: [
        { name: 'operation', type: 'select', default: 'query' },
        { name: 'sqlVersion', type: 'hidden', initial: 1 },
        { name: 'sqlMode', type: 'select', default: 'once', showIf: { operation: ['query'], sqlVersion: ['1'] } },
        { name: 'sql', type: 'code', showIf: { operation: ['query', 'execute'] } },
      ] }),
    })
    const all = fields(database)
    const visible = (config: Record<string, unknown>) => all.filter((field) => isVisible(field, config, all)).map((field) => field.name)
    expect(visible({})).toEqual(['operation', 'sql'])
    expect(visible(defaultConfig(database))).toEqual(['operation', 'sqlMode', 'sql'])
    expect(visible({ operation: 'select', sqlVersion: 1 })).toEqual(['operation'])
    expect(outputPorts(database, { operation: 'select', pagination: true })).toEqual(['main', 'page'])
    expect(outputPorts(database, { operation: 'query', pagination: true })).toEqual(['main'])
    expect(outputPorts(database, { operation: 'exists' })).toEqual(['main'])
    database.behaviorVersion = 2
    expect(outputPorts(database, { operation: 'exists', pagination: true })).toEqual(['true', 'false'])
    expect(outputPorts(database, { operation: 'select', pagination: true })).toEqual(['main', 'page'])
  })

  it('routes Key Exists to two branches or one filter output', () => {
    const kv = create(NodeTypeSchema, { type: 'core.kvStore', behaviorVersion: 1, outputs: ['main'], dynamicOutputs: true })
    expect(outputPorts(kv, { operation: 'exists' })).toEqual(['true', 'false'])
    expect(outputPorts(kv, { operation: 'exists', existsOutput: 'filter', passWhen: 'notExists' })).toEqual(['main'])
    for (const operation of ['get', 'set', 'delete']) {
      expect(outputPorts(kv, { operation, existsOutput: 'branches' })).toEqual(['main'])
    }
  })

  it.each([
    ['integration.postgres', 3], ['integration.mysql', 3], ['integration.mariadb', 3],
    ['integration.mssql', 2], ['integration.oracle', 2],
  ])('gives the Row Exists filter one output on %s v%i', (type, version) => {
    const database = create(NodeTypeSchema, { type, behaviorVersion: version, outputs: ['main'], dynamicOutputs: true })
    expect(outputPorts(database, { operation: 'exists' })).toEqual(['true', 'false'])
    expect(outputPorts(database, { operation: 'exists', existsOutput: 'filter' })).toEqual(['main'])
    database.behaviorVersion = version - 1
    expect(outputPorts(database, { operation: 'exists', existsOutput: 'filter' })).toEqual(['true', 'false'])
  })
})
