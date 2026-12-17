import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, test, vi } from 'vitest'
import { credentialClient, flowClient } from '@/api/client'
import { ListCredentialsResponseSchema } from '@/gen/wormation/v1/credential_pb'
import { ReviewPluginReplacementResponseSchema } from '@/gen/wormation/v1/flow_pb'
import PluginReplacement from './PluginReplacement.vue'

vi.mock('@/api/client', () => ({
  credentialClient: { listCredentials: vi.fn() },
  flowClient: { reviewPluginReplacement: vi.fn() },
  errorMessage: String,
}))
enableAutoUnmount(afterEach)

test('provider accounts require a link to this consumer version', async () => {
  vi.mocked(flowClient.reviewPluginReplacement).mockResolvedValue(create(ReviewPluginReplacementResponseSchema, {
    source: 'integration.youtube', behaviorVersion: 1, target: 'tenantpkg.youtube',
    requiredType: 'plugin:liked', notes: ['Keep page size 10, maximum pages 3.'],
  }))
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, {
    credentials: [
      { id: 'one', name: 'Channel', type: 'plugin:google', linkedPluginTypes: ['plugin:liked'] },
      { id: 'two', name: 'Other', type: 'plugin:google', linkedPluginTypes: ['plugin:older'] },
    ],
  }))
  const panel = mount(PluginReplacement, {
    props: { flowId: 'flow', nodeId: 'step', draftVersion: 1n, disabled: false },
  })
  await panel.get('button').trigger('click')
  await flushPromises()
  expect(panel.findAll('option').map(o => o.text())).toEqual(['Select a plugin credential', 'Channel'])
  expect(panel.text()).toContain('Keep page size 10, maximum pages 3.')
  vi.clearAllMocks()
})

test('HTTP grant review only offers the original binding even with multiple credentials of the same type', async () => {
  vi.mocked(flowClient.reviewPluginReplacement).mockResolvedValue(create(ReviewPluginReplacementResponseSchema, {
    source: 'integration.airtable', behaviorVersion: 1, target: 'tenantpkg.airtable',
    requiredType: 'httpBearer', previousCredential: 'original',
  }))
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, {
    credentials: [{ id: 'other', name: 'Other', type: 'httpBearer' }, { id: 'original', name: 'Existing', type: 'httpBearer' }],
  }))
  const panel = mount(PluginReplacement, {
    props: { flowId: 'flow', nodeId: 'read', draftVersion: 1n, disabled: false },
  })
  await panel.get('button').trigger('click')
  await flushPromises()
  expect(panel.findAll('option').map(o => o.text())).toEqual(['Select a plugin credential', 'Existing'])
  expect(panel.text()).not.toContain('Replace in draft')
  vi.clearAllMocks()
})

test('Gmail offers the existing HTTP binding and only linked accounts with the requested scope', async () => {
  vi.mocked(flowClient.reviewPluginReplacement).mockResolvedValue(create(ReviewPluginReplacementResponseSchema, {
    source: 'integration.gmail', requiredType: 'plugin:send', previousCredential: 'old',
  }))
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, {
    credentials: [
      { id: 'old', name: 'Existing', type: 'httpBearer' },
      { id: 'other', name: 'Other', type: 'httpBearer' },
      { id: 'read', name: 'Reader', type: 'plugin:google', linkedPluginTypes: ['plugin:read'] },
      { id: 'send', name: 'Sender', type: 'plugin:google', linkedPluginTypes: ['plugin:send'] },
    ],
  }))
  const panel = mount(PluginReplacement, {
    props: { flowId: 'flow', nodeId: 'send', draftVersion: 1n, disabled: false },
  })
  await panel.get('button').trigger('click')
  await flushPromises()
  expect(panel.findAll('option').map(o => o.text())).toEqual(['Select a plugin credential', 'Existing', 'Sender'])
  vi.clearAllMocks()
})

test('public reads stay anonymous without loading or selecting credentials', async () => {
  const rpc = vi.mocked(flowClient.reviewPluginReplacement)
  rpc.mockResolvedValue(create(ReviewPluginReplacementResponseSchema, {
    source: 'integration.wordpress', behaviorVersion: 1, target: 'tenantpkg.wordpress', review: 'public',
  }))
  const panel = mount(PluginReplacement, {
    props: { flowId: 'flow', nodeId: 'read', draftVersion: 1n, disabled: false },
  })
  await panel.get('button').trigger('click')
  await flushPromises()
  expect(panel.text()).toContain('anonymous')
  expect(panel.find('select').exists()).toBe(false)
  expect(credentialClient.listCredentials).not.toHaveBeenCalled()
  await panel.get('button').trigger('click')
  await flushPromises()
  expect(rpc).toHaveBeenLastCalledWith({
    flowId: 'flow', nodeId: 'read', draftVersion: 1n, credentialId: '', review: 'public',
  })
  vi.clearAllMocks()
})

test('only an explicitly reviewed binding can replace the current saved revision', async () => {
  const rpc = vi.mocked(flowClient.reviewPluginReplacement)
  rpc.mockImplementation(async request => create(ReviewPluginReplacementResponseSchema, {
    source: 'integration.old', behaviorVersion: 1, target: 'tenantpkg.example@1:abc',
    credential: request.credentialId, requiredType: 'plugin:verified',
    review: request.credentialId ? 'reviewed' : '',
  }))
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, {
    credentials: [{ id: 'old', name: 'Old', type: 'httpBearer' }, { id: 'new', name: 'New', type: 'plugin:verified' }],
  }))
  const panel = mount(PluginReplacement, {
    props: { flowId: 'flow', nodeId: 'step', draftVersion: 3n, disabled: false },
  })
  async function select() {
    await panel.get('button').trigger('click')
    await flushPromises()
    expect(panel.findAll('option').map(o => o.text())).toEqual(['Select a plugin credential', 'New'])
    await panel.get('select').setValue('new')
    await flushPromises()
    expect(panel.text()).toContain('Replace in draft')
  }
  await select()
  await panel.get('button:last-child').trigger('click')
  await select()
  await panel.setProps({ draftVersion: 4n })
  expect(panel.text()).not.toContain('Replace in draft')
  expect(rpc.mock.calls.every(([request]) => !request.review)).toBe(true)
  await select()
  await panel.get('button').trigger('click')
  await flushPromises()
  expect(rpc).toHaveBeenLastCalledWith({
    flowId: 'flow', nodeId: 'step', draftVersion: 4n, credentialId: 'new', review: 'reviewed',
  })
  expect(panel.emitted('saved')).toHaveLength(1)
})
