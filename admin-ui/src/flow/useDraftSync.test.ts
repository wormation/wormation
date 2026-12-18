import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { effectScope, nextTick, ref } from 'vue'
import { flowClient } from '@/api/client'
import { FlowSchema, GetFlowResponseSchema, SaveFlowResponseSchema, WatchFlowResponseSchema, type WatchFlowResponse } from '@/gen/wormation/v1/flow_pb'
import { useDraftSync } from './useDraftSync'
import { draftDiff } from './draftDiff'

vi.mock('@/api/client', () => ({
  flowClient: { watchFlow: vi.fn(), getFlow: vi.fn(), saveFlow: vi.fn() }, errorMessage: String,
}))
const write = vi.mocked(flowClient.saveFlow)
const read = vi.mocked(flowClient.getFlow)
const stream = vi.mocked(flowClient.watchFlow)
const flow = (name: string, draftVersion: bigint) => create(FlowSchema, { id: 'one', name, draftVersion })
const advance = (ms = 0) => vi.advanceTimersByTimeAsync(ms)
let scope = effectScope()
beforeEach(() => {
  vi.useFakeTimers()
  localStorage.clear()
  scope = effectScope()
})
afterEach(() => {
  scope.stop()
  vi.useRealTimers()
  vi.resetAllMocks()
})

async function setup(unsupported = false) {
  const user = ref('one')
  const tenant = ref('tenant')
  const base = ref(1n)
  const saved = ref('initial')
  const name = ref(saved.value)
  const blocked = ref(false)
  const saving = ref(false)
  let push: (value: WatchFlowResponse) => void = () => { throw new Error('No stream') }
  const event = (draftVersion: bigint) => create(WatchFlowResponseSchema, { id: 'one', draftVersion, editable: true })
  stream.mockImplementation(async function* () {
    if (unsupported) throw new ConnectError('old', Code.Unimplemented)
    yield event(base.value)
    while (true) yield await new Promise<WatchFlowResponse>(resolve => { push = resolve })
  })
  const sync = scope.run(() => useDraftSync({
    context: () => ({ id: 'one', user: user.value, tenant: tenant.value }),
    base, saved, saving, snapshot: () => name.value, persisted: f => f.name,
    draft: () => flow(name.value, base.value), blocked: () => blocked.value,
    readonly: () => false, validate: () => undefined, badges: vi.fn(),
    acknowledge: f => { base.value = f.draftVersion },
    replace: f => { name.value = saved.value = f.name; base.value = f.draftVersion },
    success: vi.fn(), failure: vi.fn(), clear: vi.fn(),
  }))
  if (!sync) throw new Error('Inactive test scope')
  write.mockImplementation(async request => create(SaveFlowResponseSchema, {
    flow: flow(request.flow?.name ?? '', base.value + 1n),
  }))
  await advance()
  return { ...sync, name, user, tenant, base, saved, blocked, notify: (version: bigint) => push(event(version)) }
}

it('waits for opt-in, idle and gestures, enforces cooldown and cancels on undo or navigation', async () => {
  const s = await setup()
  s.name.value = 'first'
  await advance(5000)
  expect(write).not.toHaveBeenCalled()
  s.autosave.value = true
  await advance(2000)
  s.name.value = 'burst'
  await advance(2999)
  expect(write).not.toHaveBeenCalled()
  await advance(1)
  expect(write.mock.calls[0]?.[0]).toMatchObject({ expectedDraftVersion: 1n, message: 'Autosave', flow: { name: 'burst' } })
  s.name.value = 'again'
  await advance(29999)
  expect(write).toHaveBeenCalledTimes(1)
  s.blocked.value = true
  await advance(10000)
  s.blocked.value = false
  await advance(3000)
  expect(write).toHaveBeenCalledTimes(2)
  s.name.value = 'undo'
  await nextTick()
  s.name.value = s.saved.value
  await advance(35000)
  s.user.value = 'two'
  expect(s.autosave.value).toBe(false)
  s.user.value = 'one'
  expect(s.autosave.value).toBe(true)
  s.tenant.value = 'other'
  expect(s.autosave.value).toBe(false)
  s.autosave.value = true
  s.name.value = 'pending'
  await nextTick()
  scope.stop()
  await advance(5000)
  expect(write).toHaveBeenCalledTimes(2)
})

it('skips manual saves on load, after saving and after reverting an edit', async () => {
  const s = await setup()
  await s.save()
  expect(write).not.toHaveBeenCalled()

  s.name.value = 'changed'
  await s.save()
  await s.save()
  s.name.value = 'temporary'
  await nextTick()
  s.name.value = 'changed'
  await s.save()
  expect(write).toHaveBeenCalledTimes(1)
  expect(s.base.value).toBe(2n)
})

it('queues manual flush, ignores own echo and protects newer edits during a write', async () => {
  const s = await setup()
  write.mockImplementationOnce(() => new Promise(resolve => setTimeout(() => resolve(create(SaveFlowResponseSchema, { flow: flow('sent', 2n) })), 500)))
  s.name.value = 'sent'
  const pending = s.save()
  s.notify(2n)
  s.name.value = 'later'
  await s.save()
  await advance(501)
  await pending
  expect(write.mock.calls[1]?.[0]).toMatchObject({ expectedDraftVersion: 2n, flow: { name: 'later' } })
  expect(s.saved.value).toBe('later')
  expect(read).not.toHaveBeenCalled()
})

it('keeps edits made during a refresh and reloads only when requested', async () => {
  const s = await setup()
  const result = create(GetFlowResponseSchema, { flow: flow('remote', 2n) })
  read.mockImplementationOnce(() => new Promise(resolve => setTimeout(() => resolve(result), 500))).mockResolvedValue(result)
  s.notify(2n)
  await advance(50)
  s.name.value = 'local'
  await advance(500)
  expect(s.name.value).toBe('local')
  expect(s.stale.value).toBe(true)
  await s.save()
  expect(write).not.toHaveBeenCalled()
  await s.refresh('compare')
  expect(s.comparing.value?.name).toBe('remote')
  await s.refresh('discard')
  expect(s.name.value).toBe('remote')
  expect(s.base.value).toBe(2n)
})

it('reconciles a lost response and pauses a rejected edit without repeating writes', async () => {
  const s = await setup()
  s.autosave.value = true
  write.mockRejectedValueOnce(new ConnectError('lost', Code.Unavailable))
  read.mockResolvedValue(create(GetFlowResponseSchema, { flow: flow('sent', 2n) }))
  s.name.value = 'sent'
  await advance(60000)
  expect(s.base.value).toBe(2n)
  expect(write).toHaveBeenCalledTimes(1)
  write.mockRejectedValueOnce(new ConnectError('invalid', Code.InvalidArgument))
  s.name.value = 'invalid'
  await advance(60000)
  expect(write).toHaveBeenCalledTimes(2)
  expect(s.paused.value).toContain('invalid')
  expect(s.saved.value).toBe('sent')
})

it('keeps manual CAS on older servers and reports offline conflicts', async () => {
  const s = await setup(true)
  s.autosave.value = true
  s.name.value = 'mine'
  await advance(5000)
  expect(write).not.toHaveBeenCalled()
  write.mockRejectedValueOnce(new ConnectError('conflict', Code.FailedPrecondition))
  read.mockResolvedValue(create(GetFlowResponseSchema, { flow: flow('other', 3n) }))
  await s.save()
  expect(s.stale.value).toBe(true)
  expect(s.base.value).toBe(1n)
  expect(s.name.value).toBe('mine')
})

it('drops responses from a previous editor and cancels a disabled pending timer', async () => {
  const s = await setup()
  s.name.value = 'first tenant'
  s.autosave.value = true
  await advance(1000)
  s.autosave.value = false
  await advance(5000)
  expect(write).not.toHaveBeenCalled()
  write.mockImplementationOnce(() => new Promise(resolve => setTimeout(() => resolve(create(SaveFlowResponseSchema, {
    flow: flow('first tenant', 7n),
  })), 200)))
  const sent = s.save()
  s.tenant.value = 'new'
  await advance(201)
  await sent
  expect(s.saved.value).toBe('initial')
  expect(s.base.value).toBe(1n)
})

it('defers updates during gestures, coalesces notices and skips a duplicate', async () => {
  const s = await setup()
  s.blocked.value = true
  read.mockResolvedValue(create(GetFlowResponseSchema, { flow: flow('newest', 3n) }))
  s.notify(2n)
  await advance()
  s.notify(3n)
  await advance()
  expect(read).not.toHaveBeenCalled()
  s.blocked.value = false
  await advance()
  s.notify(3n)
  await advance()
  expect(s.name.value).toBe('newest')
  expect(read).toHaveBeenCalledTimes(1)
  expect(write).not.toHaveBeenCalled()
})

it('compares pinned behavior, connections and settings without exposing values', () => {
  const local = create(FlowSchema, {
    nodes: [{ id: 'a', configJson: 'secret', behaviorVersion: 2 }], edges: [{ from: 'a', to: 'b' }],
    settings: { environment: 'secret' },
  })
  const lines = draftDiff(local, create(FlowSchema, { nodes: [{ id: 'a', behaviorVersion: 1 }] })).join(' ')
  expect(lines).toMatch(/settings.*pinned version.*configuration.*connection/)
  expect(lines).not.toContain('secret')
})
