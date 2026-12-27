import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, it, vi } from 'vitest'
import { runClient } from '@/api/client'
import { GetNotificationPreferencesResponseSchema, UpdateNotificationPreferencesResponseSchema } from '@/gen/wormation/v1/run_pb'
import NotificationPreferences from './NotificationPreferences.vue'

vi.mock('@/api/client', () => ({ runClient: { getNotificationPreferences: vi.fn(), updateNotificationPreferences: vi.fn() } }))
enableAutoUnmount(afterEach)
afterEach(() => {
  localStorage.clear()
  vi.resetAllMocks()
  vi.unstubAllGlobals()
})

async function setup(permission: NotificationPermission) {
  const request = vi.fn(async () => permission)
  const unsubscribe = vi.fn()
  const sub = { endpoint: 'https://web.push.apple.com/example', unsubscribe }
  const manager = { subscribe: vi.fn(async () => sub), getSubscription: vi.fn(async () => sub) }
  const registration = { pushManager: manager }
  vi.stubGlobal('isSecureContext', true)
  vi.stubGlobal('PushManager', class {})
  vi.stubGlobal('Notification', { permission, requestPermission: request })
  vi.stubGlobal('navigator', { serviceWorker: {
    register: vi.fn(), ready: Promise.resolve(registration), getRegistration: async () => registration,
  } })
  let push = false
  vi.mocked(runClient.getNotificationPreferences).mockImplementation(async () => create(GetNotificationPreferencesResponseSchema, {
    pushPublicKey: 'key', pushEnabled: push, deviceInUse: push, emailAvailable: false,
  }))
  vi.mocked(runClient.updateNotificationPreferences).mockImplementation(async input => {
    if (input.action?.case === 'subscribeJson') push = true
    if (input.action?.case === 'disablePush') push = false
    return create(UpdateNotificationPreferencesResponseSchema)
  })
  const view = mount(NotificationPreferences, { props: { tenant: 'Shop', email: 'manager@example.test', identity: 'manager:shop' } })
  await flushPromises()
  return { view, toggle: view.get('#push-toggle'), request, manager, unsubscribe }
}

it('only prompts after a click and revokes push without needing email', async () => {
  const { toggle, request, manager, unsubscribe } = await setup('granted')
  expect(request).not.toHaveBeenCalled()
  await toggle.trigger('click')
  await flushPromises()
  expect(request).toHaveBeenCalledOnce()
  expect(manager.subscribe).toHaveBeenCalledWith({ userVisibleOnly: true, applicationServerKey: 'key' })
  expect(toggle.attributes('aria-checked')).toBe('true')
  await toggle.trigger('click')
  await flushPromises()
  expect(toggle.attributes('aria-checked')).toBe('false')
  expect(unsubscribe).toHaveBeenCalledOnce()
})

it('keeps push off on dismissal and explains blocked permissions', async () => {
  const { toggle, manager } = await setup('default')
  await toggle.trigger('click')
  await flushPromises()
  expect(manager.subscribe).not.toHaveBeenCalled()
  expect(toggle.attributes('aria-checked')).toBe('false')
  const blocked = await setup('denied')
  expect(blocked.view.text()).toContain('site settings')
  expect(blocked.request).not.toHaveBeenCalled()
})

it('leaves the switch off and cleans up if registration fails', async () => {
  const { toggle, unsubscribe } = await setup('granted')
  vi.mocked(runClient.updateNotificationPreferences).mockRejectedValueOnce(new Error('Unavailable'))
  await toggle.trigger('click')
  await flushPromises()
  expect(toggle.attributes('aria-checked')).toBe('false')
  expect(unsubscribe).toHaveBeenCalledOnce()
})

it('requires fresh consent after permission is revoked outside the app', async () => {
  const { toggle, request, unsubscribe } = await setup('granted')
  await toggle.trigger('click')
  await flushPromises()
  vi.stubGlobal('Notification', { permission: 'denied', requestPermission: request })
  window.dispatchEvent(new Event('focus'))
  await flushPromises()
  expect(toggle.attributes('aria-checked')).toBe('false')
  expect(unsubscribe).toHaveBeenCalledOnce()
  expect(request).toHaveBeenCalledOnce()
})
