import { create } from '@bufbuild/protobuf'
import { beforeEach, expect, it, vi } from 'vitest'
import { credentialClient, pluginClient } from '@/api/client'
import { confirmState, settleConfirm } from '@/composables/useConfirm'
import { CredentialSchema, CredentialTypeSchema, ListCredentialFlowsResponseSchema } from '@/gen/wormation/v1/credential_pb'
import { ListPluginCredentialsResponseSchema, ReviewPluginCredentialsResponseSchema } from '@/gen/wormation/v1/plugin_pb'
import { moveTargets, useCredentialMove } from './useCredentialMove'

vi.mock('@/api/client', () => ({
  credentialClient: { listCredentialFlows: vi.fn() },
  pluginClient: { listPluginCredentials: vi.fn(), reviewPluginCredentials: vi.fn() },
  errorMessage: String,
}))

const type = (id: string, pluginVersion: string, extra = {}) =>
  create(CredentialTypeSchema, { type: id, pluginPackage: 'calendar', pluginVersion, ...extra })
const target = type('plugin:new', '0.3.0')
const types = new Map([
  type('plugin:old', '0.2.0'), target, type('plugin:next', '0.4.0'), type('plugin:off', '0.1.0', { unavailable: true }),
  type('plugin:devlink.x', 'dev'), type('plugin:mail', '1.0.0', { pluginPackage: 'mail' }),
].map(t => [t.type, t]))
const item = create(CredentialSchema, { id: 'a', name: 'Team', type: 'plugin:old', linkedPluginTypes: ['plugin:old', 'plugin:new'] })
const page = (linked: boolean) => create(ListPluginCredentialsResponseSchema, {
  installation: 'target', candidates: [{
    id: 'a', targetType: 'plugin:new', revision: 'r1', linked, sourcePackage: 'calendar', sourceVersion: '0.2.0',
  }],
})

beforeEach(() => {
  vi.clearAllMocks()
  vi.mocked(pluginClient.listPluginCredentials).mockResolvedValue(page(true))
  vi.mocked(pluginClient.reviewPluginCredentials).mockResolvedValue(create(ReviewPluginCredentialsResponseSchema))
  vi.mocked(credentialClient.listCredentialFlows).mockResolvedValue(
    create(ListCredentialFlowsResponseSchema, { flows: [{ id: 'f', name: 'Planning' }] }))
})

it('offers only other available versions of the same plugin', () => {
  expect(moveTargets(item, types).map(t => [t.label, t.linked])).toEqual([['calendar 0.3.0', true], ['calendar 0.4.0', false]])
  expect(moveTargets(create(CredentialSchema, { type: 'githubApi' }), types)).toEqual([])
  const provider = new Map(types).set('plugin:old', type('plugin:old', '0.2.0', { credentialProvider: true }))
  expect(moveTargets(item, provider)).toEqual([])
})

it('names both versions and the flows, then moves with the reviewed revision', async () => {
  const reload = vi.fn().mockResolvedValue(undefined)
  const done = useCredentialMove(reload)(item, target)
  await vi.waitFor(() => { expect(confirmState.open).toBe(true) })
  expect(confirmState.message).toContain('belong to calendar 0.3.0 instead of calendar 0.2.0')
  expect(confirmState.message).toContain('Used by: Planning.')
  expect(pluginClient.reviewPluginCredentials).not.toHaveBeenCalled()
  settleConfirm(true)
  await done
  expect(pluginClient.reviewPluginCredentials).toHaveBeenCalledWith({
    installation: 'target',
    changes: [{ id: 'a', targetType: 'plugin:new', revision: 'r1', grant: true, moveHere: true }],
  })
  expect(reload).toHaveBeenCalledOnce()
})

it('changes nothing when canceled or when access was revoked meanwhile', async () => {
  const reload = vi.fn().mockResolvedValue(undefined)
  const move = useCredentialMove(reload)
  const canceled = move(item, target)
  await vi.waitFor(() => { expect(confirmState.open).toBe(true) })
  settleConfirm(false)
  await canceled
  expect(reload).not.toHaveBeenCalled()
  vi.mocked(pluginClient.listPluginCredentials).mockResolvedValue(page(false))
  await move(item, target)
  expect(confirmState.open).toBe(false)
  expect(reload).toHaveBeenCalledOnce()
  expect(pluginClient.reviewPluginCredentials).not.toHaveBeenCalled()
})
