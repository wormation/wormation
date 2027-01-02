import { create, toBinary } from '@bufbuild/protobuf'
import { expect, test } from 'vitest'
import { AssistantPinMappingSchema, AssistantPurpose, ChatRequestSchema } from '@/gen/wormation/v1/assistant_pb'
import { FlowSchema } from '@/gen/wormation/v1/flow_pb'
import {
  type Proposal, appliedDraft, assistantDraft, assistantError, draftChanges, requireCurrent, restorePins,
} from './assistant'
import { markFlow } from './runSources'

const pin = '{"true":[{"key":"private-marker"}], "false":[]}'
function flow(pinDataJson = pin) {
  return create(FlowSchema, {
    id: 'flow', settings: { timezone: 'Europe/Berlin' },
    nodes: [
      { id: 'split', type: 'core.if', pinDataJson, configJson: '{"edited":true}', behaviorVersion: 1,
        description: { text: "Keep {{ $('split') }} literal", display: 'sticky' } },
      { id: 'other', type: 'core.noop', pinDataJson: '{"main":[]}' },
    ],
  })
}
const mapping = (...pairs: [string, string][]) => create(AssistantPinMappingSchema, {
  entries: pairs.map(([originalId, currentId]) => ({ originalId, currentId })),
})
function review(): Proposal {
  const base = flow()
  const sent = assistantDraft(base, AssistantPurpose.EDIT)
  return {
    id: 'job', base, sent, mapping: mapping(['split', 'next']),
    preview: { ...sent, nodes: sent.nodes.map(n => n.id === 'split' ? { ...n, id: 'next' } : { ...n, pinDataJson: '' }) },
  }
}

test('only patch requests carry port names and pinned item size never affects the request', () => {
  const base = flow()
  const marks = markFlow(base)
  const large = flow(pin.replace('private-marker', 'a'.repeat(1_048_400)))
  const many = flow(JSON.stringify({ true: Array.from({ length: 1000 }, (_, id) => ({ id })), false: [] }))
  for (const purpose of [AssistantPurpose.EDIT, AssistantPurpose.CONFIGURE, AssistantPurpose.EXPRESSION,
    AssistantPurpose.CODE, AssistantPurpose.EXPLAIN]) {
    const draft = assistantDraft(base, purpose, id => marks.steps.get(id)?.pinPorts)
    const patch = purpose === AssistantPurpose.EDIT || purpose === AssistantPurpose.CONFIGURE
    expect(draft.nodes.map(node => node.pinDataJson)).toEqual(patch ? ['{"false":[],"true":[]}', '{"main":[]}'] : ['', ''])
    expect(draft.settings).toEqual(base.settings)
    expect(draft.nodes[0]).toMatchObject({ configJson: '{"edited":true}', behaviorVersion: 1 })
    const wire = (draft: typeof base) => toBinary(ChatRequestSchema, create(ChatRequestSchema, { draft, purpose }))
    expect(wire(assistantDraft(large, purpose))).toEqual(wire(draft))
    expect(wire(assistantDraft(many, purpose))).toEqual(wire(draft))
  }
  expect(base.nodes[0]?.pinDataJson).toBe(pin)
})

test('rename carries exact local JSON; a replacement with the same ID loses its old pins visibly', () => {
  const p = review()
  const changes = draftChanges(p)
  expect(changes.renamed).toEqual([{ from: 'split', to: 'next' }])
  expect(changes.removedPins.map(node => node.id)).toEqual(['other'])
  expect(changes.removed.map(node => node.id)).toEqual(['other'])
  expect(changes.added.map(node => node.id)).toEqual(['other'])
  expect(changes.changed).toEqual([])
  expect(appliedDraft(p, p.preview, p.mapping).nodes.map(node => node.pinDataJson)).toEqual([pin, ''])
  expect(appliedDraft(p, p.preview, p.mapping).nodes[0].description).toEqual(p.base.nodes[0].description)
  expect(p.base).toEqual(flow())
  expect(p.preview.nodes[0]?.pinDataJson).not.toContain('private-marker')
})

test('no pin-only diff; stale local edits, ambiguous or missing ownership and changed results fail closed', () => {
  const p = review()
  const same = { ...p, preview: p.sent, mapping: mapping(['split', 'split'], ['other', 'other']) }
  expect(draftChanges(same).changed).toEqual([])
  expect(restorePins(same)).toEqual(p.base)
  requireCurrent(p, flow())
  expect(() => requireCurrent(p, flow(pin.replace('private-marker', 'new')))).toThrow('fresh proposal')
  expect(() => requireCurrent(p, { ...flow(), name: 'other' })).toThrow('fresh proposal')
  expect(() => restorePins({ ...p, mapping: undefined })).toThrow('Update the server')
  expect(() => restorePins({ ...p, mapping: mapping() })).toThrow('pinned outputs')
  expect(() => restorePins({ ...p, mapping: mapping(['split', 'next'], ['other', 'next']) })).toThrow('pinned outputs')
  expect(() => restorePins({ ...p, mapping: mapping(['split', 'next'], ['split', 'other']) })).toThrow('pinned outputs')
  const duplicate = p.preview.nodes.map(node => ({ ...node, id: 'next' }))
  expect(() => restorePins({ ...p, preview: { ...p.preview, nodes: duplicate } })).toThrow('pinned outputs')
  expect(() => restorePins({ ...same, preview: flow('{"true":[]}') })).toThrow('pinned outputs')
  expect(() => appliedDraft(p, p.preview, mapping())).toThrow('preview')
  expect(() => appliedDraft(p, p.sent, p.mapping)).toThrow('preview')
  const empty = create(FlowSchema)
  expect(restorePins({ id: 'job', base: empty, sent: empty, preview: empty })).toEqual(empty)
})

test('distinguish transport errors from context and job limits', () => {
  expect(assistantError('HTTP 413')).toContain('proxy')
  expect(assistantError('Error, decoded message length too large')).toContain('server')
  expect(assistantError('assistant context exceeds 96 KiB')).toBe('assistant context exceeds 96 KiB')
  expect(assistantError('too many pending assistant requests')).toBe('too many pending assistant requests')
})
