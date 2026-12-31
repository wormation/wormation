import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'

import { flowClient } from '@/api/client'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import {
  FlowNodeUpdatesSchema, ListNodeUpdatesResponseSchema, NodeUpdateSchema, NodeUpdateSource, NodeUpdateState,
} from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'

import FlowUpdatesView from './FlowUpdatesView.vue'

vi.mock('@/api/client', () => ({
  errorMessage: (error: Error) => error.message,
  flowClient: { listNodeUpdates: vi.fn() },
}))
enableAutoUnmount(afterEach)

const list = vi.mocked(flowClient.listNodeUpdates)
const fetchNode = create(NodeUpdateSchema, {
  id: 'fetch', name: 'Fetch orders', typeName: 'HTTP Request', source: NodeUpdateSource.BUILT_IN,
  state: NodeUpdateState.UPDATE_AVAILABLE, currentVersion: '1', availableVersion: '2', published: true,
})
const issue = create(NodeUpdateSchema, {
  id: 'issue', name: 'Create issue', typeName: 'github.issue', source: NodeUpdateSource.PLUGIN, package: 'github',
  state: NodeUpdateState.PUBLISH_TO_APPLY, currentVersion: '2.0.0', availableVersion: '2.1.0', published: true,
})
const orders = create(FlowNodeUpdatesSchema, {
  id: 'orders', name: 'Import orders', active: true, publishedVersion: 1n, nodeCount: 3, nodes: [fetchNode, issue],
})

beforeEach(() => {
  vi.clearAllMocks()
  list.mockResolvedValue(create(ListNodeUpdatesResponseSchema, {
    flows: [orders], flowCount: 1, updateAvailable: 2, publishToApply: 1, nextOffset: 50,
  }))
})

async function show(path = '/flows/updates', role = 'editor') {
  const pinia = createPinia()
  useAuthStore(pinia).user = create(UserSchema, { tenantId: 'tenant', role })
  const empty = { render: () => null }
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/flows', name: 'flows', component: empty },
      { path: '/flows/health', name: 'flow-health', component: empty },
      { path: '/flows/schedules', name: 'flow-schedules', component: empty },
      { path: '/flows/data-flow-map', name: 'data-flow-map', component: empty },
      { path: '/flows/webhooks', name: 'flow-webhooks', component: empty },
      { path: '/flows/updates', name: 'flow-updates', component: FlowUpdatesView },
      { path: '/flows/:id', name: 'flow', component: empty },
    ],
  })
  await router.push(path)
  const view = mount(RouterView, { global: { plugins: [pinia, router] } })
  await flushPromises()
  return { view, router }
}

it('lists the outdated nodes below their flow and links the next step', async () => {
  const { view, router } = await show()
  expect(view.get('h2').text()).toBe('Import orders')
  const rows = view.findAll('ul[aria-label="Outdated nodes in Import orders"] > li')
  const line = (index: number) => rows[index]!.text().replace(/\s+/g, ' ')
  expect(line(0)).toMatch(/HTTP Request.*v1.*v2.*Draft and published.*Review update/)
  expect(rows[0]!.get('a').attributes('href')).toBe('/flows/orders?focusNode=fetch')
  expect(line(1)).toMatch(/github\.issue · github plugin.*2\.0\.0.*2\.1\.0.*Publish to apply.*Open flow/)
  expect(rows[1]!.get('a').attributes('href')).toBe('/flows/orders')
  expect(view.get('nav[aria-label="Flow overview"]').findAll('a').map(tab => tab.text()))
    .toEqual(['Health', 'Webhooks', 'Schedules', 'Node updates (2)', 'Data Flow Map'])

  const press = async (name: string) => {
    await view.findAll('button').find(button => button.text() === name)!.trigger('click')
    await flushPromises()
  }
  await press('Next')
  expect(list.mock.lastCall?.[0]).toMatchObject({ offset: 50 })
  await press('Update available')
  await press('Plugin')
  expect(router.currentRoute.value.query).toEqual({ state: 'available', source: 'plugin' })
  expect(list.mock.lastCall?.[0]).toMatchObject({
    state: NodeUpdateState.UPDATE_AVAILABLE, source: NodeUpdateSource.PLUGIN, offset: 0,
  })
})

it('loads the remaining nodes of a flow', async () => {
  const { view } = await show()
  const last = create(NodeUpdateSchema, { ...fetchNode, id: 'last', name: 'Last node' })
  list.mockResolvedValueOnce(create(ListNodeUpdatesResponseSchema, { flows: [create(FlowNodeUpdatesSchema, { ...orders, nodes: [last] })] }))
  await view.findAll('button').find(button => button.text() === 'Show more nodes (1)')!.trigger('click')
  await flushPromises()
  expect(list.mock.lastCall?.[0]).toMatchObject({ flowId: 'orders', nodeOffset: 2 })
  expect(view.text()).toContain('Last node')
  expect(view.text()).not.toContain('Show more nodes')
})

it('offers viewers no update and separates empty results from failures', async () => {
  const { view: viewer } = await show('/flows/updates', 'viewer')
  expect(viewer.text()).toContain('Fetch orders')
  expect(viewer.text()).not.toContain('Review update')

  list.mockResolvedValue(create(ListNodeUpdatesResponseSchema))
  expect((await show()).view.text()).toContain('All nodes use the latest available version.')
  list.mockResolvedValue(create(ListNodeUpdatesResponseSchema, { flowCount: 1 }))
  expect((await show('/flows/updates?q=missing')).view.text()).toContain('No outdated nodes match these filters.')
  list.mockRejectedValue(new Error('offline'))
  expect((await show()).view.get('[role="alert"]').text()).toBe('offline')
})
