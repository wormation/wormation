import { create } from '@bufbuild/protobuf'
import { createPinia } from 'pinia'
import { useAuthStore } from '@/stores/auth'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { GetUpdateStatusResponseSchema, UpdateCheckState } from '@/gen/wormation/v1/system_pb'
import { flushPromises, mount } from '@vue/test-utils'
import { expect, it, vi } from 'vitest'

import { systemClient } from '@/api/client'
import { GetSystemStatusResponseSchema } from '@/gen/wormation/v1/system_pb'

import SystemView from './SystemView.vue'

vi.mock('@/api/client', () => ({
  systemClient: { getSystemStatus: vi.fn(), getUpdateStatus: vi.fn(), checkForUpdates: vi.fn() },
  errorMessage: (error: Error) => error.message,
}))

it('explains which worker credential checks need attention', async () => {
  vi.mocked(systemClient.getSystemStatus).mockResolvedValue(create(GetSystemStatusResponseSchema, {
    configuration: {
      serverCredentialKeyConfigured: true,
      onlineWorkers: 4n,
      workersMissingCredentialKey: 1n,
      workersMismatchedCredentialKey: 2n,
      workersWithoutCredentialKeyReport: 1n,
    },
  }))
  const pinia = createPinia()
  useAuthStore(pinia).user = create(UserSchema, { tenantId: 'tenant', superAdmin: true })
  vi.mocked(systemClient.getUpdateStatus).mockResolvedValue(create(GetUpdateStatusResponseSchema, { state: UpdateCheckState.PENDING }))
  vi.mocked(systemClient.checkForUpdates).mockResolvedValue(create(GetUpdateStatusResponseSchema, { state: UpdateCheckState.UP_TO_DATE }))
  const view = mount(SystemView, { global: { plugins: [pinia], stubs: { RouterLink: true } } })
  await flushPromises()
  expect(view.text()).toContain('Waiting for first check')
  await view.findAll('button').find(b => b.text() === 'Check now')?.trigger('click')
  await flushPromises()
  expect(view.text()).toContain('Up to date')
  expect(view.text()).toContain('1 online worker has no credential private key')
  expect(view.text()).toContain('WORMATION_CREDENTIALS_PRIVATE_KEY_FILE')
  expect(view.text()).toContain('2 online workers have a mismatched credential key')
  expect(view.text()).toContain('1 online worker hasn’t reported credential key status')
  expect(view.text()).not.toContain('All online workers report a credential key')
  view.unmount()
})

it('shows the plugin cache only when the server reports it', async () => {
  const pinia = createPinia()
  useAuthStore(pinia).user = create(UserSchema, { tenantId: 'tenant', superAdmin: true })
  for (const plugins of [undefined, { loaded: 17, limit: 17, compiledSizeBytes: 140n * 1024n * 1024n }]) {
    vi.mocked(systemClient.getSystemStatus).mockResolvedValue(create(GetSystemStatusResponseSchema, { plugins }))
    const view = mount(SystemView, { global: { plugins: [pinia], stubs: { RouterLink: true, UpdateStatus: true } } })
    await flushPromises()
    expect(view.text().includes('17 loaded · limit 17 · 140 MiB compiled code')).toBe(!!plugins)
    expect(view.text().includes('Loaded plugins')).toBe(!!plugins)
    view.unmount()
  }
})
