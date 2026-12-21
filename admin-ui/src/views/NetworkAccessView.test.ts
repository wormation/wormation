// @vitest-environment jsdom
import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, expect, it, vi } from 'vitest'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { ListWorkersResponseSchema } from '@/gen/wormation/v1/system_pb'
import NetworkAccessView from './NetworkAccessView.vue'

const client = vi.hoisted(() => ({
  listWorkers: vi.fn(),
  listInstallationTenants: vi.fn(),
  listPluginNetworkRules: vi.fn(),
}))
vi.mock('@/api/client', () => ({ systemClient: client, teamClient: client, errorMessage: String }))

beforeEach(() => {
  vi.resetAllMocks()
  client.listInstallationTenants.mockResolvedValue({ tenants: [{ id: 'one', name: 'One', slug: 'one' }] })
  client.listPluginNetworkRules.mockResolvedValue({ rules: [] })
})

it('warns before selecting a tenant if any online worker allows private HTTP requests', async () => {
  client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema, {
    workers: [
      { online: true, httpAllowPrivateNetworks: false },
      { online: true },
      { online: true, httpAllowPrivateNetworks: true },
    ],
  }))
  const view = mount(NetworkAccessView)
  await flushPromises()
  const warning = view.get('[role="alert"]').text()
  expect(warning).toContain('internal services')
  expect(warning).toContain('WORMATION_HTTP_ALLOW_PRIVATE_NETWORKS=false')
  expect(view.text()).toContain('has no effect on HTTP Request nodes')
  expect(client.listPluginNetworkRules).not.toHaveBeenCalled()

  client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema, {
    workers: [
      { online: false, httpAllowPrivateNetworks: true },
      { online: true, httpAllowPrivateNetworks: false },
    ],
  }))
  await view.findAll('button').find(button => button.text() === 'Reload')?.trigger('click')
  await flushPromises()
  expect(view.find('[role="alert"]').exists()).toBe(false)
  expect(view.text()).toContain('All online workers block')
  expect(view.text()).toContain('WORMATION_HTTP_ALLOW_PRIVATE_NETWORKS=true')
  view.unmount()
})

it.each([
  { workers: [] },
  { workers: [{ online: true }, { online: true, httpAllowPrivateNetworks: false }] },
])('does not assume a policy for missing reports: $workers', async ({ workers }) => {
  client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema, { workers }))
  const view = mount(NetworkAccessView)
  await flushPromises()
  expect(view.text()).toContain('unconfirmed')
  expect(view.find('[role="alert"]').exists()).toBe(false)
  view.unmount()
})

it('keeps tenant controls available when worker status fails', async () => {
  client.listWorkers.mockRejectedValueOnce(new Error('offline'))
  const view = mount(NetworkAccessView)
  await flushPromises()
  expect(view.text()).toContain('Could not check private network access')
  expect(view.get('#network-tenant').attributes('disabled')).toBeUndefined()
  view.getComponent(SimpleSelect).vm.$emit('update:modelValue', 'one')
  await flushPromises()
  expect(client.listPluginNetworkRules).toHaveBeenCalledWith({ tenantId: 'one' }, expect.anything())
  expect(view.text()).toContain('Installed plugins cannot reach private destinations')
  view.unmount()
})
