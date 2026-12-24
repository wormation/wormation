import { create } from '@bufbuild/protobuf'
import { expect, it } from 'vitest'
import { NodeSettingsSchema, NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import { graphEdge } from './convert'
import { freshData, replaceable, replacementChoices, replacementEdges } from './replaceNode'

const main = ['main']
const branches = ['true', 'false']
const incoming = (source: string, input = 'main') => graphEdge(source, 'main', 'x', input)
const outgoing = (port: string) => graphEdge('x', port, 'end', 'main')

it('keeps main and maps only the primary output when branching changes', () => {
  const edges = [incoming('a'), outgoing('main')]
  expect(replacementEdges('x', edges, main, main, main)).toEqual({ kept: edges, lost: [] })
  expect(replacementEdges('x', edges, main, main, branches).kept).toEqual([incoming('a'), outgoing('true')])
  expect(replacementEdges('x', [...branches, 'error'].map(outgoing), [...branches, 'error'], main, main))
    .toEqual({ kept: [outgoing('main')], lost: [outgoing('false'), outgoing('error')] })
  expect(replacementEdges('x', edges, main, main, [])).toEqual({ kept: [incoming('a')], lost: [outgoing('main')] })
  expect(replacementEdges('x', [], main, main, main)).toEqual({ kept: [], lost: [] })
})

it('fills named inputs in order and drops duplicates on collapse', () => {
  const merged = [incoming('a', 'input1'), incoming('b', 'input2')]
  const plain = [incoming('a'), incoming('b')]
  expect(replacementEdges('x', [...plain, incoming('c')], main, ['input1', 'input2'], main))
    .toEqual({ kept: merged, lost: [incoming('c')] })
  expect(replacementEdges('x', [...merged, incoming('a', 'input3')], main, main, main))
    .toEqual({ kept: plain, lost: [incoming('a', 'input3')] })
  expect(replacementEdges('x', [outgoing('true'), outgoing('main')], branches, main, main))
    .toEqual({ kept: [outgoing('main')], lost: [outgoing('main')] })
})

const step = create(NodeTypeSchema, { type: 'core.noop', inputs: main, outputs: main, behaviorVersion: 3 })
const trigger = create(NodeTypeSchema, { type: 'trigger.start', trigger: true, outputs: main })
const merge = create(NodeTypeSchema, { type: 'core.merge', inputs: ['input1', 'input2'], outputs: main })
it('limits candidates by role, membership, visibility and version family', () => {
  const excluded = ['core.group', 'core.note', 'core.loop']
  expect(excluded.some(replaceable)).toBe(false)
  const types = [step, trigger, merge, ...excluded.map(type => ({ ...step, type })),
    { ...step, type: 'hidden', configSchemaJson: '{"hiddenFromPicker":true}' }]
  expect(replacementChoices(types, 'gone', undefined, false)).toEqual([step, trigger, merge])
  expect(replacementChoices(types, 'gone', false, false)).toEqual([step, merge])
  expect(replacementChoices(types, 'gone', true, false)).toEqual([trigger])
  expect(replacementChoices(types, 'gone', false, true)).toEqual([step])
  expect(replacementChoices(types, step.type, false, false)).toEqual([merge])
  expect(replacementChoices([{ ...step, type: 'tenantpkg.p.x@2:a' }], 'tenantpkg.p.x@1:b', false, false)).toEqual([])
})

it('preserves definition order and resets all settings with the insertion version', () => {
  expect(freshData({
    definitionIndex: 2, type: 'core.http', config: { credential: 'old' }, disabled: true, name: 'Request',
    settings: create(NodeSettingsSchema, { retry: { maxAttempts: 3 } }), behaviorVersion: 1, pinData: '{"main":[{}]}',
  }, step)).toStrictEqual({ definitionIndex: 2, type: step.type, config: {}, disabled: false, behaviorVersion: 3 })
})
