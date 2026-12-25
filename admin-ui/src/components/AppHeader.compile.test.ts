import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, disposePinia } from 'pinia'
import { expect, it, vi } from 'vitest'
import { shallowRef } from 'vue'
import { toast } from 'vue-sonner'

import { pluginClient } from '@/api/client'
import AppHeader from '@/components/AppHeader.vue'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { GetServerInfoResponseSchema } from '@/gen/wormation/v1/plugin_pb'
import { useAuthStore } from '@/stores/auth'
import { useFlowStore } from '@/stores/flows'

vi.mock('vue-sonner', () => ({ toast: { success: vi.fn(), error: vi.fn() } }))
vi.mock('@/api/client', () => ({
  pluginClient: { getServerInfo: vi.fn() },
  systemClient: { getUpdateStatus: vi.fn(), checkForUpdates: vi.fn() },
  teamClient: { listTenants: async () => ({ tenants: [] }) },
}))
vi.mock('vue-router', () => ({
  useRouter: () => ({ currentRoute: shallowRef({ path: '/flows' }) }),
}))

it('waits for compiling dev builds before reloading node types and toasting', async () => {
  vi.useFakeTimers()
  const pinia = createPinia()
  const auth = useAuthStore(pinia)
  const flows = useFlowStore(pinia)
  const loadNodeTypes = vi.spyOn(flows, 'loadNodeTypes').mockResolvedValue(undefined)
  const serverInfo = vi.mocked(pluginClient.getServerInfo)
  const successToast = vi.mocked(toast.success)
  successToast.mockClear()

  const header = mount(AppHeader, {
    global: {
      plugins: [pinia],
      stubs: { RouterLink: { template: '<a><slot /></a>' }, QuickMenu: true, GuideLink: true, AppearanceDialog: true, AppLogo: true },
    },
  })

  try {
    serverInfo.mockResolvedValueOnce(create(GetServerInfoResponseSchema, {
      pluginDevLinksEnabled: true,
      builds: { hello: 'abcdef123:100:pending' },
      compiling: false,
    }))
    auth.user = create(UserSchema, { tenantId: 'active', role: 'owner' })
    await flushPromises()
    expect(flows.isPluginCompiling('devlink.hello.hello.greet')).toBe(true)
    expect(loadNodeTypes).not.toHaveBeenCalled()

    serverInfo.mockResolvedValueOnce(create(GetServerInfoResponseSchema, {
      pluginDevLinksEnabled: true,
      builds: { hello: 'abcdef123:100:compiling' },
      compiling: true,
    }))
    await vi.advanceTimersByTimeAsync(400)
    await flushPromises()
    expect(flows.isPluginCompiling('devlink.hello.hello.greet')).toBe(true)
    expect(loadNodeTypes).not.toHaveBeenCalled()
    expect(successToast).not.toHaveBeenCalled()

    serverInfo.mockResolvedValueOnce(create(GetServerInfoResponseSchema, {
      pluginDevLinksEnabled: true,
      builds: { hello: 'abcdef123:100' },
      compiling: false,
    }))
    await vi.advanceTimersByTimeAsync(400)
    await flushPromises()
    expect(flows.isPluginCompiling('devlink.hello.hello.greet')).toBe(false)
    expect(loadNodeTypes).toHaveBeenCalledTimes(1)
    expect(loadNodeTypes).toHaveBeenCalledWith(true)
    expect(successToast).toHaveBeenCalledWith('Loaded hello (sha abcdef)')

    // The server drops the same build from memory and loads it again.
    for (const [revision, compiling] of [['abcdef123:100:compiling', true], ['abcdef123:100', false]] as const) {
      serverInfo.mockResolvedValueOnce(create(GetServerInfoResponseSchema, {
        pluginDevLinksEnabled: true, builds: { hello: revision }, compiling,
      }))
      await vi.advanceTimersByTimeAsync(400)
      await flushPromises()
    }
    expect(loadNodeTypes).toHaveBeenCalledTimes(2)
    expect(successToast).toHaveBeenCalledTimes(1)

    serverInfo.mockResolvedValueOnce(create(GetServerInfoResponseSchema, {
      pluginDevLinksEnabled: true, builds: { hello: 'fedcba987:200' }, compiling: false,
    }))
    await vi.advanceTimersByTimeAsync(400)
    await flushPromises()
    expect(successToast).toHaveBeenLastCalledWith('Rebuilt hello (sha fedcba)')
  } finally {
    header.unmount()
    disposePinia(pinia)
    vi.useRealTimers()
  }
})

it('reloads node types when installed plugin compilation finishes without dev links', async () => {
  vi.useFakeTimers()
  const pinia = createPinia()
  const auth = useAuthStore(pinia)
  const flows = useFlowStore(pinia)
  const loadNodeTypes = vi.spyOn(flows, 'loadNodeTypes').mockResolvedValue(undefined)
  const serverInfo = vi.mocked(pluginClient.getServerInfo)

  const header = mount(AppHeader, {
    global: {
      plugins: [pinia],
      stubs: { RouterLink: { template: '<a><slot /></a>' }, QuickMenu: true, GuideLink: true, AppearanceDialog: true, AppLogo: true },
    },
  })

  try {
    serverInfo.mockResolvedValueOnce(create(GetServerInfoResponseSchema, {
      pluginDevLinksEnabled: false,
      builds: {},
      compiling: true,
    }))
    auth.user = create(UserSchema, { tenantId: 'active', role: 'owner' })
    await flushPromises()
    expect(flows.isPluginCompiling('tenantpkg.acme.fetch')).toBe(true)
    expect(flows.isPluginCompiling('core.log')).toBe(false)
    expect(loadNodeTypes).not.toHaveBeenCalled()

    serverInfo.mockResolvedValueOnce(create(GetServerInfoResponseSchema, {
      pluginDevLinksEnabled: false,
      builds: {},
      compiling: false,
    }))
    await vi.advanceTimersByTimeAsync(400)
    await flushPromises()
    expect(flows.isPluginCompiling('tenantpkg.acme.fetch')).toBe(false)
    expect(loadNodeTypes).toHaveBeenCalledTimes(1)
    expect(loadNodeTypes).toHaveBeenCalledWith(true)
  } finally {
    header.unmount()
    disposePinia(pinia)
    vi.useRealTimers()
  }
})
