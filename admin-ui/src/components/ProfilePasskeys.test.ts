import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, it, vi } from 'vitest'
import { authClient } from '@/api/client'
import { ListPasskeysResponseSchema, RemovePasskeyResponseSchema } from '@/gen/wormation/v1/auth_pb'
import ProfilePasskeys from './ProfilePasskeys.vue'

vi.mock('@/api/client', () => ({
  authClient: { listPasskeys: vi.fn(), removePasskey: vi.fn() },
  errorMessage: () => 'Check your current password.',
}))
enableAutoUnmount(afterEach)
afterEach(() => vi.resetAllMocks())
const list = vi.mocked(authClient.listPasskeys)
const remove = vi.mocked(authClient.removePasskey)

it('omits empty settings when enrollment is disabled or the server predates passkeys', async () => {
  list.mockResolvedValueOnce(create(ListPasskeysResponseSchema))
    .mockRejectedValueOnce(new ConnectError('older server', Code.Unimplemented))
    .mockRejectedValueOnce(new ConnectError('permission does not allow this operation', Code.PermissionDenied))
  for (let i = 0; i < 3; i++) {
    const wrapper = mount(ProfilePasskeys)
    await flushPromises()
    expect(wrapper.find('section').exists()).toBe(false)
  }
})

it('keeps recovery available without WebAuthn and clears passwords after errors and cancellation', async () => {
  list.mockResolvedValue(create(ListPasskeysResponseSchema, {
    canRegister: false,
    passkeys: [{ id: 'key-1', name: 'Office', current: true, createdAt: '2027-01-02T10:00:00Z' }],
  }))
  remove.mockRejectedValueOnce(new ConnectError('wrong password', Code.PermissionDenied))
    .mockResolvedValueOnce(create(RemovePasskeyResponseSchema))
  const wrapper = mount(ProfilePasskeys)
  await flushPromises()
  expect(wrapper.text()).toContain('Never')
  expect(wrapper.text()).not.toContain('Add passkey')
  const open = () => wrapper.get('[aria-label="Remove Office"]').trigger('click')
  await open()
  await flushPromises()
  expect(wrapper.text()).toContain('including this one')
  const input = () => wrapper.get<HTMLInputElement>('#key-password')
  await input().setValue('mistake')
  await wrapper.get('form').trigger('submit')
  await flushPromises()
  expect(input().element.value).toBe('')
  expect(wrapper.get('[role="alert"]').text()).toContain('current password')
  await input().setValue('cancelled')
  await wrapper.get('form button[type="button"]').trigger('click')
  await open()
  await flushPromises()
  expect(input().element.value).toBe('')
  expect(remove).toHaveBeenCalledTimes(1)
  list.mockResolvedValue(create(ListPasskeysResponseSchema))
  await input().setValue('confirmed')
  await wrapper.get('form').trigger('submit')
  await flushPromises()
  expect(remove).toHaveBeenLastCalledWith({ id: 'key-1', password: 'confirmed' }, expect.anything())
  expect(wrapper.text()).toContain('Passkey removed.')
  expect(wrapper.text()).not.toContain('Office')
})
