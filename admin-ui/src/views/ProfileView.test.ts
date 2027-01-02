import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount, RouterLinkStub } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { afterEach, expect, it, vi } from 'vitest'
import { toast } from 'vue-sonner'
import { authClient } from '@/api/client'
import { ListMcpConnectionsResponseSchema, UserSchema } from '@/gen/wormation/v1/auth_pb'
import { TenantMembershipSchema } from '@/gen/wormation/v1/team_pb'
import { useAuthStore } from '@/stores/auth'
import ProfileView from './ProfileView.vue'

vi.mock('@/api/client', () => ({ authClient: { listMcpConnections: vi.fn(), listPasskeys: async () => ({ passkeys: [], canRegister: false }) } }))
vi.mock('vue-sonner', () => ({ toast: { success: vi.fn(), error: vi.fn() } }))
enableAutoUnmount(afterEach)
afterEach(() => {
  vi.resetAllMocks()
  vi.unstubAllGlobals()
})

const url = 'https://public.example.test/mcp'
const list = vi.mocked(authClient.listMcpConnections)

function profile() {
  const pinia = createPinia()
  setActivePinia(pinia)
  const auth = useAuthStore()
  auth.user = create(UserSchema, { id: 'a', displayName: '  ', email: 'me@example.test', tenantId: 'one', role: 'viewer' })
  auth.tenants = [create(TenantMembershipSchema, { id: 'two', name: 'Other' })]
  const wrapper = mount(ProfileView, { global: { plugins: [pinia], stubs: { RouterLink: RouterLinkStub } } })
  return { auth, wrapper }
}

it('matches only the active membership, updates access and clears on logout', async () => {
  list.mockResolvedValue(create(ListMcpConnectionsResponseSchema, { url }))
  const { auth, wrapper } = profile()
  expect(wrapper.text()).toContain('Not set')
  expect(wrapper.text()).toContain('Tenant ID')
  expect(wrapper.text()).toContain('one')
  expect(wrapper.text()).not.toContain('Other')
  expect(wrapper.text()).toContain('viewer')
  expect(wrapper.text()).not.toContain('Installation administrator')
  const displayName = 'Alexandra'.repeat(30)
  auth.user = create(UserSchema, { id: 'a', displayName, tenantId: 'two', role: 'editor', superAdmin: true })
  await flushPromises()
  expect(wrapper.text()).toContain(displayName)
  expect(wrapper.text()).toContain('Other')
  expect(wrapper.text()).toContain('editor')
  expect(wrapper.text()).toContain('Installation administrator')
  expect(wrapper.text()).not.toContain('viewer')
  auth.user = undefined
  await flushPromises()
  expect(wrapper.text()).toBe('')
})

it('keeps the profile usable during failure and distinguishes an unconfigured endpoint', async () => {
  list.mockRejectedValueOnce(new Error()).mockResolvedValueOnce(create(ListMcpConnectionsResponseSchema))
  const { wrapper } = profile()
  await flushPromises()
  expect(wrapper.text()).toContain('me@example.test')
  await wrapper.get('[role=alert] button').trigger('click')
  await flushPromises()
  expect(wrapper.text()).toContain('Ask your administrator')
  expect(wrapper.text()).not.toContain('Copy URL')
  expect(wrapper.find('input').exists()).toBe(false)
})

it('copies only the server URL and leaves it selectable when clipboard permission is denied', async () => {
  const writeText = vi.fn().mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error())
  vi.stubGlobal('navigator', { clipboard: { writeText } })
  list.mockResolvedValue(create(ListMcpConnectionsResponseSchema, { url }))
  const { wrapper } = profile()
  await flushPromises()
  const copy = wrapper.get('section:has(#mcp-url-label) button')
  await copy.trigger('click')
  expect(writeText).toHaveBeenCalledWith(url)
  expect(toast.success).toHaveBeenCalled()
  await copy.trigger('click')
  expect(toast.error).toHaveBeenCalled()
  expect(wrapper.get('input').element.value).toBe(url)
  expect(wrapper.get('input').element.readOnly).toBe(true)
})
