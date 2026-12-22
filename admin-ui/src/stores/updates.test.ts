import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, disposePinia } from 'pinia'
import { expect, it, vi } from 'vitest'
import { shallowRef } from 'vue'

import { systemClient } from '@/api/client'
import AdminSettingsNav from '@/components/AdminSettingsNav.vue'
import AppHeader from '@/components/AppHeader.vue'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { GetUpdateStatusResponseSchema, UpdateCheckState as State } from '@/gen/wormation/v1/system_pb'
import { useAuthStore } from './auth'
import { useUpdatesStore } from './updates'

vi.mock('@/api/client', () => ({
  systemClient: { getUpdateStatus: vi.fn(), checkForUpdates: vi.fn() },
  teamClient: { listTenants: async () => ({ tenants: [] }) },
}))
vi.mock('vue-router', () => ({
  useRouter: () => ({ currentRoute: shallowRef({ path: '/flows' }) }),
}))

it('gates shared update notices by active session, refreshes visible tabs and resets on logout', async () => {
  vi.useFakeTimers()
  const pinia = createPinia()
  const auth = useAuthStore(pinia)
  const store = useUpdatesStore(pinia)
  const global = { plugins: [pinia], stubs: {
    RouterLink: { template: '<a><slot /></a>' }, QuickMenu: true, GuideLink: true, AppearanceDialog: true, AppLogo: true,
  } }
  const header = mount(AppHeader, { global })
  const nav = mount(AdminSettingsNav, { global })
  const request = vi.mocked(systemClient.getUpdateStatus).mockReset()
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
  try {
    auth.user = create(UserSchema, { tenantId: 'active', role: 'owner' })
    await flushPromises()
    expect(header.find('a[title*="behind"]').exists()).toBe(false)
    auth.user = create(UserSchema, { superAdmin: true })
    expect(request).not.toHaveBeenCalled()
    request.mockResolvedValueOnce(create(GetUpdateStatusResponseSchema, { state: State.UP_TO_DATE }))
    auth.user = create(UserSchema, { tenantId: 'active', superAdmin: true })
    await flushPromises()
    expect(request).toHaveBeenCalledTimes(1)
    expect(header.find('a[title*="behind"]').exists()).toBe(false)
    request.mockResolvedValueOnce(create(GetUpdateStatusResponseSchema, {
      state: State.UPDATE_AVAILABLE, releasesBehind: 1,
    }))
    await vi.advanceTimersByTimeAsync(300000)
    expect(header.get('a[title*="behind"]').text()).toContain('1')
    request.mockResolvedValueOnce(create(GetUpdateStatusResponseSchema, { state: State.UP_TO_DATE }))
    await vi.advanceTimersByTimeAsync(30000)
    window.dispatchEvent(new Event('focus'))
    document.dispatchEvent(new Event('visibilitychange'))
    await flushPromises()
    expect(request).toHaveBeenCalledTimes(3)
    expect(header.find('a[title*="behind"]').exists()).toBe(false)
    request.mockResolvedValueOnce(create(GetUpdateStatusResponseSchema, {
      state: State.UPDATE_AVAILABLE, releasesBehind: 3, latestVersion: '1.0.0',
    }))
    hidden.mockReturnValue(true)
    await vi.advanceTimersByTimeAsync(1800000)
    expect(request).toHaveBeenCalledTimes(3)
    hidden.mockReturnValue(false)
    document.dispatchEvent(new Event('visibilitychange'))
    await flushPromises()
    expect(header.get('a[aria-label="3 releases behind — latest v1.0.0"]').text()).toContain('3')
    expect(nav.text()).toMatch(/Changelog\s*3/)
    vi.mocked(systemClient.checkForUpdates).mockResolvedValueOnce(create(GetUpdateStatusResponseSchema, {
      state: State.SECURITY_UPDATE_AVAILABLE, releasesBehind: 1, hasSecurityUpdates: true,
    }))
    await store.checkNow()
    expect(header.get('a[aria-label*="Security update"]').text()).toContain('Security update')
    expect(nav.text()).toContain('Security update')
    auth.user = undefined
    expect(store.status).toBeUndefined()
    await vi.advanceTimersByTimeAsync(1800000)
    expect(request).toHaveBeenCalledTimes(4)
  } finally {
    header.unmount()
    nav.unmount()
    disposePinia(pinia)
    hidden.mockRestore()
    vi.useRealTimers()
  }
})

it('retries pending reads, keeps a due refresh during a slow read and discards late results', async () => {
  vi.useFakeTimers()
  const pinia = createPinia()
  const auth = useAuthStore(pinia)
  const store = useUpdatesStore(pinia)
  const request = vi.mocked(systemClient.getUpdateStatus).mockReset()
  const manual = vi.mocked(systemClient.checkForUpdates).mockReset()
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
  const pending = create(GetUpdateStatusResponseSchema, { state: State.PENDING })
  const available = create(GetUpdateStatusResponseSchema, { state: State.UPDATE_AVAILABLE, releasesBehind: 2 })
  try {
    request.mockResolvedValue(pending)
    auth.user = create(UserSchema, { tenantId: 'active', superAdmin: true })
    await flushPromises()
    for (const [i, delay] of [10000, 30000, 60000].entries()) {
      await vi.advanceTimersByTimeAsync(delay - 1)
      expect(request).toHaveBeenCalledTimes(i + 1)
      await vi.advanceTimersByTimeAsync(1)
      expect(request).toHaveBeenCalledTimes(i + 2)
    }
    await vi.advanceTimersByTimeAsync(195000)
    expect(request).toHaveBeenCalledTimes(4)
    let finishSlow: () => void = () => { throw Error('No slow read') }
    request.mockImplementationOnce(() => new Promise(resolve => {
      finishSlow = () => resolve(pending)
    })).mockResolvedValueOnce(available)
    window.dispatchEvent(new Event('focus'))
    await vi.advanceTimersByTimeAsync(5000)
    expect(request).toHaveBeenCalledTimes(5)
    finishSlow()
    await flushPromises()
    expect(request).toHaveBeenCalledTimes(6)
    expect(store.indicator?.count).toBe(2)
    expect(manual).not.toHaveBeenCalled()
    let finishLate: () => void = () => { throw Error('No late read') }
    request.mockImplementationOnce(() => new Promise(resolve => {
      finishLate = () => resolve(available)
    }))
    await vi.advanceTimersByTimeAsync(300000)
    auth.user = create(UserSchema, { tenantId: 'active', role: 'editor' })
    finishLate()
    await flushPromises()
    expect(store.status).toBeUndefined()
    await vi.advanceTimersByTimeAsync(600000)
    expect(request).toHaveBeenCalledTimes(7)
  } finally {
    disposePinia(pinia)
    hidden.mockRestore()
    vi.useRealTimers()
  }
})
