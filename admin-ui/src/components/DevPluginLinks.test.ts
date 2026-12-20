import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, it, vi } from 'vitest'
import { pluginClient } from '@/api/client'
import { confirmState, settleConfirm } from '@/composables/useConfirm'
import {
  DevPluginSchema, LinkDevPluginResponseSchema, ListDevPluginsResponseSchema,
  PreviewDevPluginResponseSchema, ReviewDevPluginResponseSchema,
} from '@/gen/wormation/v1/plugin_pb'
import DevPluginLinks from './DevPluginLinks.vue'

vi.mock('vue-router', () => ({ useRoute: () => ({ hash: '' }) }))
vi.mock('@/api/client', () => ({
  errorMessage: (e: Error) => e.message,
  pluginClient: {
    listDevPlugins: vi.fn(), previewDevPlugin: vi.fn(), linkDevPlugin: vi.fn(),
    reviewDevPlugin: vi.fn(), reloadDevPlugin: vi.fn(), unlinkDevPlugin: vi.fn(),
    browseDevPluginDirectories: vi.fn(),
  },
}))

function button(name: string) {
  const found = Array.from(document.querySelectorAll('button')).find(b => b.textContent?.trim().startsWith(name))
  if (!found) throw new Error(`Missing ${name}`)
  return found
}
afterEach(() => {
  vi.resetAllMocks()
  document.body.innerHTML = ''
})

it('shows the access of a protocol 0.3.0 project and links only after explicit trust', async () => {
  vi.mocked(pluginClient.listDevPlugins).mockResolvedValue(create(ListDevPluginsResponseSchema, {}))
  vi.mocked(pluginClient.previewDevPlugin).mockResolvedValue(create(PreviewDevPluginResponseSchema, {
    package: 'capacities', version: '1.0.1', protocol: '0.3.0', digest: 'a'.repeat(64),
    kinds: [{ kind: 'capacities.read', requires: ['expressions', 'batch', 'http'] }],
    hosts: ['api.capacities.io'],
    credentials: [{ id: 'account', label: 'Capacities', origin: 'https://api.capacities.io', required: true }],
    confirmation: 'review-token',
  }))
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
  expect(pluginClient.linkDevPlugin).not.toHaveBeenCalled()
  const text = document.body.textContent ?? ''
  expect(text).toContain('Review capacities 1.0.1')
  expect(text).toContain('expressions, batch, http')
  expect(text).toContain('api.capacities.io')
  expect(text).toContain('Capacities (https://api.capacities.io, required)')
  expect(button('Trust and link').disabled).toBe(true)
  const trust = document.querySelector<HTMLInputElement>('input[type="checkbox"]')!
  trust.click()
  await flushPromises()
  button('Trust and link').click()
  await flushPromises()
  expect(pluginClient.linkDevPlugin).toHaveBeenCalledWith(expect.objectContaining({
    path: '/projects/plugin-capacities', confirmation: 'review-token',
  }))
  wrapper.unmount()
})

it('keeps the active build and approves a pending access change only after confirmation', async () => {
  const link = create(DevPluginSchema, {
    package: 'capacities', protocol: '0.3.0', digest: 'b'.repeat(64), lastBuiltAt: new Date().toISOString(),
    review: { status: 'pending', pendingDigest: 'c'.repeat(64), changes: ['Host added: other.example'], confirmation: 'pending-token' },
  })
  vi.mocked(pluginClient.listDevPlugins).mockResolvedValue(create(ListDevPluginsResponseSchema, { links: [link] }))
  vi.mocked(pluginClient.reviewDevPlugin).mockResolvedValue(create(ReviewDevPluginResponseSchema, {}))
  const wrapper = mount(DevPluginLinks, { props: { manage: true }, attachTo: document.body })
  await flushPromises()
  const text = document.body.textContent ?? ''
  expect(text).toContain('Host added: other.example')
  expect(text).toContain(`Build ${'b'.repeat(12)} keeps running until you approve`)
  button('Approve changes').click()
  await flushPromises()
  expect(confirmState.open).toBe(true)
  settleConfirm(false)
  await flushPromises()
  expect(pluginClient.reviewDevPlugin).not.toHaveBeenCalled()
  button('Approve changes').click()
  await flushPromises()
  settleConfirm(true)
  await flushPromises()
  expect(pluginClient.reviewDevPlugin).toHaveBeenCalledWith({
    package: 'capacities', confirmation: 'pending-token', approve: true,
  })
  button('Decline').click()
  await flushPromises()
  expect(pluginClient.reviewDevPlugin).toHaveBeenLastCalledWith({
    package: 'capacities', confirmation: 'pending-token', approve: false,
  })
  wrapper.unmount()
})
