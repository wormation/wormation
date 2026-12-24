import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { pluginClient } from '@/api/client'
import {
  DevPluginSchema, LinkDevPluginResponseSchema, ListDevPluginsResponseSchema,
  ListProtectedBindingsResponseSchema, ReloadDevPluginResponseSchema,
} from '@/gen/wormation/v1/plugin_pb'
import { NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import { useFlowStore } from '@/stores/flows'
import DevPluginLinks from './DevPluginLinks.vue'

vi.mock('vue-router', () => ({ useRoute: () => ({ hash: '' }) }))
vi.mock('@/api/client', () => ({
  errorMessage: (e: Error) => e.message,
  pluginClient: {
    listDevPlugins: vi.fn(), linkDevPlugin: vi.fn(), listProtectedBindings: vi.fn(),
    reloadDevPlugin: vi.fn(), unlinkDevPlugin: vi.fn(),
    browseDevPluginDirectories: vi.fn(),
  },
}))

function button(name: string) {
  const found = Array.from(document.querySelectorAll('button')).find(b => b.textContent?.trim().startsWith(name))
  if (!found) throw new Error(`Missing ${name}`)
  return found
}
beforeEach(() => {
  setActivePinia(createPinia())
})
afterEach(() => {
  vi.useRealTimers()
  vi.resetAllMocks()
  document.body.innerHTML = ''
})

it('shows progress only on the requested directory and confirms an unchanged digest across polls', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  const digest = 'a'.repeat(64)
  vi.mocked(pluginClient.listDevPlugins).mockResolvedValue(create(ListDevPluginsResponseSchema, {
    links: [{ package: 'first', digest }, { package: 'second', digest }],
  }))
  vi.mocked(pluginClient.reloadDevPlugin).mockImplementationOnce(async () => {
    await new Promise(resolve => setTimeout(resolve, 200))
    return create(ReloadDevPluginResponseSchema, { digest })
  })
  const wrapper = mount(DevPluginLinks, { props: { manage: true }, attachTo: document.body })
  await flushPromises()
  const first = wrapper.get('article:first-of-type')
  const second = wrapper.get('article:last-of-type')
  const reload = first.get('button')
  await reload.trigger('click')
  expect(pluginClient.reloadDevPlugin).toHaveBeenCalledWith({ package: 'first' })
  expect(reload.text()).toBe('Reloading…')
  expect(reload.attributes('disabled')).toBeDefined()
  expect(second.get('button').text()).toBe('Reload now')
  await vi.advanceTimersByTimeAsync(200)
  expect(reload.text()).toBe('Reload now')
  expect(reload.attributes('disabled')).toBeUndefined()
  await vi.advanceTimersByTimeAsync(1500)
  expect(first.get('[role="status"]').text()).toContain('Build digest unchanged')
  expect(second.find('[role="status"]').exists()).toBe(false)
  await vi.advanceTimersByTimeAsync(4500)
  expect(first.find('[role="status"]').exists()).toBe(false)
  wrapper.unmount()
})

it('shows reload failures on the directory and replaces them with the new digest on retry', async () => {
  vi.mocked(pluginClient.listDevPlugins).mockResolvedValue(create(ListDevPluginsResponseSchema, {
    links: [{ package: 'example', digest: 'a'.repeat(64) }],
  }))
  vi.mocked(pluginClient.reloadDevPlugin)
    .mockRejectedValueOnce(new Error('Invalid manifest'))
    .mockResolvedValueOnce(create(ReloadDevPluginResponseSchema, { digest: 'b'.repeat(64) }))
  const wrapper = mount(DevPluginLinks, { props: { manage: true }, attachTo: document.body })
  await flushPromises()
  button('Reload now').click()
  await flushPromises()
  expect(wrapper.get('article [role="alert"]').text()).toBe('Reload failed: Invalid manifest')
  expect(wrapper.find('[role="status"]').exists()).toBe(false)
  button('Reload now').click()
  await flushPromises()
  expect(wrapper.find('[role="alert"]').exists()).toBe(false)
  expect(wrapper.get('article [role="status"]').text()).toContain('Reloaded build bbbbbbbbbbbb.')
  wrapper.unmount()
})

it('shows validation details once and clears the failure after an automatic rebuild', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  const link = { package: 'example', lastBuiltAt: '2026-01-01T10:00:00Z' }
  vi.mocked(pluginClient.listDevPlugins)
    .mockResolvedValueOnce(create(ListDevPluginsResponseSchema, { links: [link] }))
    .mockResolvedValueOnce(create(ListDevPluginsResponseSchema, {
      links: [{ ...link, lastError: 'Invalid manifest', failedDigest: 'a'.repeat(64) }],
    }))
    .mockResolvedValue(create(ListDevPluginsResponseSchema, {
      links: [{ ...link, lastBuiltAt: '2026-01-01T10:01:00Z' }],
    }))
  vi.mocked(pluginClient.reloadDevPlugin).mockRejectedValueOnce(new Error('Invalid manifest'))
  const wrapper = mount(DevPluginLinks, { props: { manage: true }, attachTo: document.body })
  await flushPromises()
  button('Reload now').click()
  await flushPromises()
  expect(wrapper.text().match(/Invalid manifest/g)).toHaveLength(1)
  expect(wrapper.get('[role="alert"]').text()).toBe('Reload failed.')
  await vi.advanceTimersByTimeAsync(1500)
  expect(wrapper.find('[role="alert"]').exists()).toBe(false)
  expect(wrapper.text()).not.toContain('Invalid manifest')
  wrapper.unmount()
})

it('links a project directly', async () => {
  vi.mocked(pluginClient.listDevPlugins).mockResolvedValue(create(ListDevPluginsResponseSchema, {}))
  vi.mocked(pluginClient.linkDevPlugin).mockResolvedValue(create(LinkDevPluginResponseSchema, {}))
  const wrapper = mount(DevPluginLinks, { props: { manage: true }, attachTo: document.body })
  await flushPromises()
  button('Add plugin directory').click()
  await flushPromises()
  const input = document.querySelector<HTMLInputElement>('input[placeholder^="/absolute"]')!
  input.value = '/projects/plugin-capacities'
  input.dispatchEvent(new Event('input'))
  await flushPromises()
  button('Save directory').click()
  await flushPromises()
  expect(pluginClient.linkDevPlugin).toHaveBeenCalledWith({
    path: '/projects/plugin-capacities', componentPath: '', tenantHosts: [],
  })
  wrapper.unmount()
})

it('offers protected bindings only for links with protected actions', async () => {
  const link = (name: string) => create(DevPluginSchema, {
    package: name, protocol: '0.3.0', digest: 'b'.repeat(64), lastBuiltAt: new Date().toISOString(),
    installation: `${name}-installation`, kinds: [`devlink.${name}.api`],
  })
  vi.mocked(pluginClient.listDevPlugins).mockResolvedValue(create(ListDevPluginsResponseSchema, { links: [link('plain'), link('forge')] }))
  vi.mocked(pluginClient.listProtectedBindings).mockResolvedValue(create(ListProtectedBindingsResponseSchema, {}))
  const flows = useFlowStore()
  flows.descriptors = [
    create(NodeTypeSchema, { type: 'devlink.plain.api', configSchemaJson: '{"fields":[]}' }),
    create(NodeTypeSchema, { type: 'devlink.forge.api', configSchemaJson: '{"protectedHttp":"verifyToken"}' }),
  ]
  const wrapper = mount(DevPluginLinks, { props: { manage: true }, attachTo: document.body })
  await flushPromises()
  const offered = Array.from(document.querySelectorAll('button')).filter(b => b.textContent?.includes('Protected HTTP bindings'))
  expect(offered).toHaveLength(1)
  offered[0]!.click()
  await flushPromises()
  expect(pluginClient.listProtectedBindings).toHaveBeenCalledWith({ installation: 'forge-installation' })
  wrapper.unmount()
})
