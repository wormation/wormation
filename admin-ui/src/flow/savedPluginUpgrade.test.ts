import { create } from '@bufbuild/protobuf'
import { beforeEach, expect, it, vi } from 'vitest'
import { assistantClient, flowClient } from '@/api/client'
import { ChatResponseSchema } from '@/gen/wormation/v1/assistant_pb'
import { ApplyPluginUpgradeResponseSchema, GetFlowResponseSchema, NodeTypeSchema, PluginUpgradeFlowSchema, ReviewPluginUpgradeResponseSchema } from '@/gen/wormation/v1/flow_pb'
import { PluginVersionSchema } from '@/gen/wormation/v1/plugin_pb'
import { acceptMove, prepareDraft, ready, saveDraft } from './savedPluginUpgrade'

vi.mock('@/api/client', () => ({
  flowClient: { getFlow: vi.fn(), reviewPluginUpgrade: vi.fn(), applyPluginUpgrade: vi.fn() },
  assistantClient: { chat: vi.fn() },
}))

const source = 'tenantpkg.demo.lookup@1.0.0:old'
const target = 'tenantpkg.demo.lookup@2.0.0:new'
const from = create(PluginVersionSchema, { package: 'demo', version: '1.0.0', kinds: [source], digest: 'old' })
const to = create(PluginVersionSchema, { package: 'demo', version: '2.0.0', kinds: [target], digest: 'new' })
const flow = create(PluginUpgradeFlowSchema, { id: 'flow', draftVersion: 3n, draftNodes: 1n, name: 'PRIVATE' })
const signal = new AbortController().signal
const types = new Map([source, target].map(type => [type, create(NodeTypeSchema, {
  type, configSchemaJson: JSON.stringify({ fields: [
    { name: type === source ? 'customerId' : 'accountId', type: 'text' },
    { name: 'auth', type: 'password' }, { name: 'hidden', type: 'text', sensitive: true },
  ] }),
})]))
const config = { customerId: '{{ $json.PRIVATE }}', auth: 'PRIVATE', hidden: 'PRIVATE' }
const prepare = (ai: boolean) => prepareDraft(flow, undefined, from, to, types, ai, signal)

beforeEach(() => {
  vi.resetAllMocks()
  vi.mocked(flowClient.getFlow).mockResolvedValue(create(GetFlowResponseSchema, { flow: {
    id: flow.id, draftVersion: 3n, nodes: [{ id: 'a', type: source, configJson: JSON.stringify(config) }, { id: 'b' }],
    edges: [{ from: 'a', to: 'b' }],
  } }))
  vi.mocked(flowClient.reviewPluginUpgrade).mockResolvedValue(create(ReviewPluginUpgradeResponseSchema, {
    diagnostics: [{ nodeId: 'a', status: 'Needs input' }],
  }))
})

it('sends pins once, rejects sensitive moves and saves only an accepted, revalidated mapping', async () => {
  vi.mocked(assistantClient.chat).mockImplementation(async function* () {
    yield create(ChatResponseSchema, { expression: JSON.stringify(['auth', 'hidden', 'unknown', 'customerId']
      .map(from => ({ index: 0, from, to: 'accountId' }))) })
  })
  const draft = await prepare(true)
  expect(assistantClient.chat).toHaveBeenCalledTimes(1)
  expect(JSON.stringify(vi.mocked(assistantClient.chat).mock.calls[0]?.[0])).not.toContain('PRIVATE')
  expect(draft.downstream.map(n => n.id)).toEqual(['b'])
  expect(draft.suggestions).toEqual([{ id: 'a', from: 'customerId', to: 'accountId' }])
  await expect(saveDraft(draft, signal)).rejects.toThrow()
  expect(flowClient.applyPluginUpgrade).not.toHaveBeenCalled()
  vi.mocked(flowClient.reviewPluginUpgrade).mockResolvedValueOnce(create(ReviewPluginUpgradeResponseSchema, {
    diagnostics: [{ nodeId: 'a', status: 'Ready' }], patch: [{ nodeId: 'a' }], review: 'reviewed',
  }))
  const move = draft.suggestions[0]
  if (!move) throw new Error('Missing mapping')
  await acceptMove(draft, move, signal)
  expect(ready(draft)).toBe(true)
  expect(flowClient.reviewPluginUpgrade).toHaveBeenCalledTimes(2)
  expect(draft.selection[0]?.configJson).toBe(JSON.stringify({ auth: 'PRIVATE', hidden: 'PRIVATE', accountId: config.customerId }))
  vi.mocked(flowClient.applyPluginUpgrade).mockResolvedValue(create(ApplyPluginUpgradeResponseSchema, { draftVersion: 4n }))
  await saveDraft(draft, signal)
  expect(flowClient.applyPluginUpgrade).toHaveBeenCalledWith({
    flowId: 'flow', draftVersion: 3n, selection: draft.selection, review: 'reviewed',
  }, { signal })
  await expect(saveDraft(draft, signal)).rejects.toThrow()
})

it('keeps unresolved drafts available when AI is disabled, times out or returns malformed suggestions', async () => {
  expect(ready(await prepare(false))).toBe(false)
  expect(assistantClient.chat).not.toHaveBeenCalled()
  vi.mocked(assistantClient.chat).mockImplementationOnce(() => { throw new Error('timeout') })
    .mockImplementationOnce(async function* () { yield create(ChatResponseSchema, { expression: '{}' }) })
  for (let i = 0; i < 2; i++) {
    const draft = await prepare(true)
    expect(draft.guidance).toContain('editor')
    expect(draft.suggestions).toEqual([])
    expect(draft.preview?.diagnostics[0]?.status).toBe('Needs input')
  }
  expect(flowClient.applyPluginUpgrade).not.toHaveBeenCalled()
})

it('rejects a stale revision before making an assistant request', async () => {
  vi.mocked(flowClient.getFlow).mockResolvedValueOnce(create(GetFlowResponseSchema, { flow: { draftVersion: 4n } }))
  await expect(prepare(true)).rejects.toThrow('Draft changed')
  expect(assistantClient.chat).not.toHaveBeenCalled()
  expect(flowClient.reviewPluginUpgrade).not.toHaveBeenCalled()
})
