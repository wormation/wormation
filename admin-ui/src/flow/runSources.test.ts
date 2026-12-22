import { create } from '@bufbuild/protobuf'
import { expect, test } from 'vitest'

import { FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { RunStateSchema } from '@/gen/wormation/v1/run_pb'
import { canvasStates, changedSteps, coversInput, hasBinary, hasOutput, inputItems, markFlow, type RunRecord, staleInput, staleOutput } from './runSources'

type Step = { id: string; type?: string; config?: object; pin?: object; disabled?: boolean }
const steps: Step[] = [{ id: 'start', type: 'trigger.start' }, { id: 'a' }, { id: 'b' }, { id: 'merge', type: 'core.merge' }]
const wires = [['start', 'a'], ['start', 'b'], ['a', 'merge', 'input1'], ['b', 'merge', 'input2']]
function graph(list = steps, edges = wires, settings = {}) {
  return markFlow(create(FlowSchema, {
    nodes: list.map(({ id, type = 'core.set', config = {}, pin, disabled }) => ({
      id, type, configJson: JSON.stringify(config), pinDataJson: pin ? JSON.stringify(pin) : '', disabled,
    })),
    edges: edges.map(([from, to, toPort = 'main']) => ({ from, to, fromPort: 'main', toPort })),
    settings,
  }))
}
const edit = (id: string, patch: Partial<Step>) => steps.map((step) => step.id === id ? { ...step, ...patch } : step)
function record(id: string, nodes: Record<string, number | string>, extra: Partial<RunRecord> = {}, run = {}): RunRecord {
  return {
    id, editor: true, graph: graph(),
    state: create(RunStateSchema, {
      run: { id, status: 'succeeded', mode: 'manual', triggerNodeId: 'start', finishedAt: 'now', ...run },
      nodes: Object.entries(nodes).map(([nodeId, value]) => ({
        nodeId, status: typeof value === 'string' ? value : 'succeeded',
        itemCounts: (typeof value === 'string' ? {} : { main: BigInt(value) }) as Record<string, bigint>,
      })),
    }),
    ...extra,
  }
}
const none = () => undefined

test('one run must cover every connected input', () => {
  const draft = graph()
  expect(coversInput(record('both', { start: 2, a: 2, b: 0 }), draft, 'merge')).toBe(true)
  expect(inputItems(record('both', { start: 2, a: 2, b: 3 }), 'merge')).toBe(5)
  // Two partial runs never combine.
  expect(coversInput(record('left', { start: 2, a: 2 }), draft, 'merge')).toBe(false)
  expect(coversInput(record('right', { start: 2, b: 2 }), draft, 'merge')).toBe(false)
  expect(coversInput(record('failed', { start: 2, a: 'failed', b: 1 }), draft, 'merge')).toBe(false)
  expect(coversInput(record('unreached', { start: 0, a: 'skipped', b: 'skipped' }), draft, 'merge')).toBe(false)
  expect(coversInput(record('discarded', { start: 1 }, {}, { dataDiscarded: true }), draft, 'a')).toBe(false)
})

test('a branch of another trigger does not block the input', () => {
  const list = [...steps, { id: 'other', type: 'trigger.webhook' }]
  const both = graph(list, [['start', 'a'], ['other', 'a']])
  expect(coversInput(record('one', { start: 1 }, { graph: both }), both, 'a')).toBe(true)
})

test('added and replaced nodes have no data', () => {
  const run = record('run', { start: 1, a: 1, b: 1 })
  expect(coversInput(run, graph([...steps, { id: 'new' }], [...wires, ['a', 'new']]), 'new')).toBe(false)
  const replaced = graph(edit('merge', { type: 'core.set' }))
  expect(coversInput(run, replaced, 'merge')).toBe(false)
  expect(hasOutput(record('run', { merge: 1 }), replaced, 'merge')).toBe(false)
})

test('upstream changes make data outdated, the node’s own parameters do not', () => {
  const run = record('run', { start: 1, a: 1, b: 1, merge: 1 })
  expect(staleInput(run, graph(), 'merge', none)).toBeUndefined()
  const own = graph(edit('merge', { config: { mode: 'append' } }))
  expect(staleInput(run, own, 'merge', none)).toBeUndefined()
  expect(staleOutput(run, own, 'merge', none)).toContain('This node changed')
  expect(staleInput(run, graph(edit('a', { config: { x: 1 } })), 'merge', none)).toContain('steps before')
  expect(staleInput(run, graph(edit('a', { disabled: true })), 'merge', none)).toContain('steps before')
  expect(staleInput(run, graph(steps, wires.slice(0, 3)), 'merge', none)).toContain('connections')
  expect(staleInput(run, graph(steps, wires.slice(1)), 'merge', none)).toContain('steps before')
  expect(staleInput(run, graph(steps, wires, { environment: 'prod' }), 'merge', none)).toContain('environment')
  expect(staleInput(run, graph(steps, wires, { environment: 'default' }), 'merge', none)).toBeUndefined()
  expect(staleInput(run, graph(steps, wires, { timezone: 'Asia/Tokyo' }), 'merge', none)).toContain('time zone')
  // Changes on another branch do not matter.
  expect(staleInput(run, graph(edit('b', { config: { x: 1 } })), 'a', none)).toBeUndefined()
})

test('a pin with the run’s own output is not a change', () => {
  const run = record('run', { start: 1, a: 1 })
  const pinned = graph(edit('start', { pin: { main: [{ id: 1 }] } }))
  expect(staleInput(run, pinned, 'a', none)).toContain('Pinned data')
  expect(staleInput(run, pinned, 'a', () => 'another')).toContain('Pinned data')
  expect(staleInput(run, pinned, 'a', () => 'run')).toBeUndefined()
  // A pin replaces its node, so reconfiguring the pinned node changes nothing.
  const reconfigured = graph(edit('start', { pin: { main: [{ id: 1 }] }, config: { path: 'x' } }))
  expect(staleInput(run, reconfigured, 'a', () => 'run')).toBeUndefined()
  expect(staleInput(record('same', { start: 1 }, { graph: pinned }), pinned, 'a', none)).toBeUndefined()
  // Key order and empty ports do not count, and production runs ignored their pins.
  const first = graph(edit('start', { pin: { main: [{ a: 1, b: 2 }] } }))
  const second = graph(edit('start', { pin: { error: [], main: [{ b: 2, a: 1 }] } }))
  expect(first.steps.get('start')?.pin).toBe(second.steps.get('start')?.pin)
  expect(staleInput(record('hook', { start: 1 }, { graph: pinned }, { mode: 'trigger' }), pinned, 'a', none)).toContain('Pinned data')
})

test('node tests add to older results and complete runs replace them', () => {
  const draft = graph()
  const source = record('source', { start: 3, a: 3, b: 3, merge: 'failed' }, { editor: false })
  const tested = record('tested', { start: 3, a: 1 }, { partial: { nodeId: 'a', action: 'test' } })
  const merged = canvasStates([tested, source], draft, 'tested')
  expect(merged.states.get('a')?.itemCounts.main).toBe(1n)
  expect(merged.states.get('merge')?.status).toBe('failed')
  expect([...merged.recorded]).toEqual(['b', 'merge'])
  const full = canvasStates([record('full', { start: 1 }), source], draft, 'full')
  expect([...full.states.keys()]).toEqual(['start'])
  expect(canvasStates([source], graph(edit('b', { type: 'core.if' })), undefined).states.has('b')).toBe(false)
})

test('counts changed and removed steps', () => {
  const run = record('run', {})
  expect(changedSteps(run, graph())).toBe(0)
  expect(changedSteps(run, graph([...edit('a', { config: { x: 1 } }), { id: 'new' }]))).toBe(1)
  expect(changedSteps(run, graph(steps.slice(0, 3), wires.slice(0, 2)))).toBe(1)
})

test('recognizes run-owned files', () => {
  const id = '3da63be4-a867-4e27-a2d5-0aca3a7e0574'
  expect(hasBinary([{ file: { nested: [{ binary: { id, size: 2 } }] } }])).toBe(true)
  expect(hasBinary([{ binary: { id: 'x', size: 2 } }, { binary: true }, { id, size: 2 }])).toBe(false)
})
