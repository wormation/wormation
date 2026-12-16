import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { expect, it, vi } from 'vitest'
import { credentialClient } from '@/api/client'
import { CheckSecretManagerResponseSchema, ListSecretManagersResponseSchema, ManagedSecretSchema } from '@/gen/wormation/v1/credential_pb'
import ManagedSecretPicker from './ManagedSecretPicker.vue'

vi.mock('@/api/client', () => ({
  credentialClient: { listSecretManagers: vi.fn(), checkSecretManager: vi.fn() },
  errorMessage: String,
}))

const manager = { id: 'manager', provider: 'onepassword', name: 'Production', revision: 3 }
const connect = { vaultId: 'a'.repeat(26), itemId: 'b'.repeat(26), fieldId: 'password' }
const success = create(CheckSecretManagerResponseSchema, { ok: true, result: 'Field is readable' })
const global = { stubs: { SimpleSelect: true, SecretManagerDialog: true } }

it('checks stable Connect IDs without KV fields and emits a draft only after success', async () => {
  vi.mocked(credentialClient.listSecretManagers).mockResolvedValue(create(ListSecretManagersResponseSchema, { managers: [manager] }))
  const check = vi.mocked(credentialClient.checkSecretManager)
    .mockResolvedValueOnce(create(CheckSecretManagerResponseSchema, { result: 'Access denied' }))
    .mockResolvedValueOnce(success)
  const view = mount(ManagedSecretPicker, { global })
  await flushPromises()
  expect(view.text()).not.toContain('Secret path')
  const inputs = view.findAll('input')
  expect(inputs).toHaveLength(4)
  for (const [i, value] of [...Object.values(connect), 'Orders'].entries()) await inputs[i]?.setValue(value)
  const submit = view.findAll('button').find(b => b.text() === 'Check & use')
  await submit?.trigger('click')
  await flushPromises()
  expect(view.text()).toContain('Access denied')
  expect(view.emitted('update:modelValue')).toBeUndefined()
  await submit?.trigger('click')
  await flushPromises()
  expect(check.mock.lastCall?.[0]).toMatchObject({ draft: { manager }, connect, path: '', key: '' })
  expect(view.emitted('update:modelValue')?.[0]?.[0]).toMatchObject({ id: '', managerId: manager.id, label: 'Orders', connect })
  view.unmount()
})

it('reuses an approved label without copying its locator into the parent', async () => {
  vi.mocked(credentialClient.listSecretManagers).mockResolvedValue(create(ListSecretManagersResponseSchema, {
    managers: [manager], references: [{ id: 'approved', managerId: manager.id, connect, label: 'Orders' }],
  }))
  const view = mount(ManagedSecretPicker, { global })
  await flushPromises()
  await view.findAll('button').find(b => b.text() === 'Orders')?.trigger('click')
  expect(view.emitted('update:modelValue')?.[0]?.[0]).toEqual(create(ManagedSecretSchema, { id: 'approved' }))
  expect(view.text()).not.toContain(connect.itemId)
  view.unmount()
})
