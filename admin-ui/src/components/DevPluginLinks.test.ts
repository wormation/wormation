import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { pluginClient } from '@/api/client'
import {
  DevPluginSchema, LinkDevPluginResponseSchema, ListDevPluginsResponseSchema,
  ListProtectedBindingsResponseSchema,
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
  vi.resetAllMocks()
  document.body.innerHTML = ''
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
