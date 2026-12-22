import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'

import { authClient } from '@/api/client'
import { clearSession, csrfToken, sessionExpired } from '@/api/session'
import SessionCheckFailed from '@/components/SessionCheckFailed.vue'
import { GetCurrentUserResponseSchema } from '@/gen/wormation/v1/auth_pb'
import { router } from '@/router'
import { useAuthStore } from '@/stores/auth'

vi.mock('@/api/client', () => ({ authClient: { getCurrentUser: vi.fn() } }))
vi.mock('@/api/session', async (original) => {
  let token: string | undefined
  let listener: (() => void) | undefined
  return {
    ...await original<object>(),
    csrfToken: () => token,
    clearSession: () => { token = undefined },
    startSession: () => { token = 'csrf' },
    onSessionExpired: (fn: () => void) => { listener = fn },
    sessionExpired: () => { token = undefined; listener?.() },
  }
})

const check = vi.mocked(authClient.getCurrentUser)
const signedIn = create(GetCurrentUserResponseSchema, { user: { id: 'a', role: 'owner', tenantId: 'one' } })

beforeEach(async () => {
  vi.useFakeTimers()
  setActivePinia(createPinia())
  check.mockReset()
  clearSession()
  await router.push('/licenses')
  const session: object = await import('@/api/session')
  if ('startSession' in session && typeof session.startSession === 'function') session.startSession()
})
afterEach(() => { vi.useRealTimers() })

async function open(path: string) {
  const done = router.push(path)
  await vi.advanceTimersByTimeAsync(1000)
  await done
}

it.each([Code.Canceled, Code.Unknown, Code.Unavailable])('keeps the session after error %s and opens the page on retry', async (code) => {
  check.mockRejectedValue(new ConnectError('failed', code))
  await open('/tables?q=a')
  const auth = useAuthStore()
  expect(check).toHaveBeenCalledTimes(2)
  expect(csrfToken()).toBe('csrf')
  expect(auth.unverifiedPath).toBe('/tables?q=a')
  expect(router.currentRoute.value.name).toBe('open-source-licenses')

  check.mockResolvedValue(signedIn)
  const wrapper = mount(SessionCheckFailed, { props: { path: '/tables?q=a' }, global: { plugins: [router] } })
  await wrapper.findAll('button')[0]!.trigger('click')
  await vi.waitFor(() => expect(router.currentRoute.value.fullPath).toBe('/tables?q=a'))
  expect(auth.unverifiedPath).toBeUndefined()
  wrapper.unmount()
})

it('recovers from one failed check without showing an error', async () => {
  check.mockRejectedValueOnce(new ConnectError('failed', Code.Unavailable)).mockResolvedValue(signedIn)
  await open('/tables')
  expect(router.currentRoute.value.name).toBe('tables')
  expect(useAuthStore().unverifiedPath).toBeUndefined()
})

it('opens sign-in when the server rejects the session', async () => {
  check.mockImplementation(() => {
    sessionExpired()
    return Promise.reject(new ConnectError('expired', Code.Unauthenticated))
  })
  await open('/tables')
  expect(csrfToken()).toBeUndefined()
  expect(router.currentRoute.value).toMatchObject({ name: 'login', query: { redirect: '/tables' } })
  expect(useAuthStore().unverifiedPath).toBeUndefined()
})

it('can start a new session when the check keeps failing', async () => {
  check.mockRejectedValue(new ConnectError('failed', Code.Unavailable))
  await open('/tables')
  const wrapper = mount(SessionCheckFailed, { props: { path: '/tables' }, global: { plugins: [router] } })
  await wrapper.findAll('button')[1]!.trigger('click')
  await flushPromises()
  await vi.waitFor(() => expect(router.currentRoute.value).toMatchObject({ name: 'login', query: { redirect: '/tables' } }))
  expect(csrfToken()).toBeUndefined()
  wrapper.unmount()
})
