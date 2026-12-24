import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'

import { flowClient } from '@/api/client'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { GetFlowListViewsResponseSchema, ListFlowFoldersResponseSchema, ListFlowsResponseSchema, type ListFlowsResponse } from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'

import FlowList from './FlowList.vue'

vi.mock('@/api/client', () => ({
  flowClient: { getFlowListViews: vi.fn(), listFlowFolders: vi.fn(), listFlows: vi.fn(), rememberFlowListView: vi.fn() },
}))

enableAutoUnmount(afterEach)
const sales = '12345678-0000-0000-0000-000000000001'
const orders = '12345678-0000-0000-0000-000000000002'

beforeEach(() => {
  vi.clearAllMocks()
  localStorage.clear()
  vi.mocked(flowClient.getFlowListViews).mockResolvedValue(create(GetFlowListViewsResponseSchema))
  vi.mocked(flowClient.listFlowFolders).mockResolvedValue(create(ListFlowFoldersResponseSchema, {
    folders: [
      { id: sales, name: 'Sales', hasContents: true },
      { id: orders, parentId: sales, name: 'Orders', hasContents: true },
    ],
  }))
  vi.mocked(flowClient.listFlows).mockImplementation(async ({ filters }) => {
    const flows = [
      { id: 'process-order', folderId: orders, folderPath: ['Sales', 'Orders'], name: 'Process order' },
      { id: 'send-email', folderId: '', name: 'Send email', icon: 'emoji:📦' },
    ].filter((flow) => (!filters?.unfiled || !flow.folderId)
      && (!filters?.folderId || filters.folderId === flow.folderId || (filters.includeSubfolders && flow.folderId === orders))
      && (!filters?.search || flow.name.includes(filters.search)))
    return create(ListFlowsResponseSchema, { flows })
  })
})

async function openFlows(path = '/flows', role = 'viewer') {
  const pinia = createPinia()
  useAuthStore(pinia).user = create(UserSchema, { id: 'user', tenantId: 'tenant', role })
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/flows', name: 'flows', component: FlowList },
      { path: '/flows/archive', name: 'flow-archive', component: { render: () => null } },
      { path: '/flows/overview', name: 'flow-overview', component: { render: () => null } },
      { path: '/flows/:id', component: { render: () => null } },
    ],
  })
  await router.push(path)
  const view = mount(RouterView, { global: { plugins: [pinia, router] } })
  await flushPromises()
  return { view, router, auth: useAuthStore(pinia) }
}

it('opens one level at a time and remembers the location independently of request scope', async () => {
  const { view, router } = await openFlows()
  expect(view.text()).toContain('Send email')
  expect(view.text()).not.toContain('Orders')
  expect(flowClient.rememberFlowListView).not.toHaveBeenCalled()
  await view.get(`[data-folder-id="${sales}"]`).trigger('click')
  await flushPromises()
  expect(view.get('tbody').text()).toBe('Orders')
  expect(router.currentRoute.value.query).toEqual({ view: 'folders', folder: sales })
  expect(vi.mocked(flowClient.rememberFlowListView).mock.lastCall?.[0].state?.filters)
    .toMatchObject({ folderId: sales, includeSubfolders: true })
  await view.get(`[data-folder-id="${orders}"]`).trigger('click')
  await flushPromises()
  expect(view.get('a[href="/flows/process-order"]').text()).toBe('Process order')
  await view.get('nav a[title="Sales"]').trigger('click')
  await flushPromises()
  await view.get('nav a[title="Flows"]').trigger('click')
  await flushPromises()
  expect(router.currentRoute.value.query).toEqual({ view: 'folders' })
  expect(vi.mocked(flowClient.rememberFlowListView).mock.lastCall?.[0].state?.filters?.unfiled).toBe(false)
  expect(flowClient.listFlowFolders).toHaveBeenCalledTimes(1)
})

it.each([true, false])('shows Delete folder in the row menu when hasContents is %s', async (hasContents) => {
  vi.mocked(flowClient.listFlowFolders).mockResolvedValueOnce(create(ListFlowFoldersResponseSchema, {
    folders: [{ id: sales, name: 'Sales', hasContents }],
  }))
  const { view } = await openFlows('/flows', 'editor')
  await view.get('tbody [aria-label="Actions for folder Sales"]').trigger('keydown', { key: 'Enter' })
  await flushPromises()
  const action = Array.from(document.querySelectorAll('[role="menuitem"]'))
    .find(item => item.textContent?.includes('Delete folder'))
  expect(action).toBeDefined()
  expect(action?.getAttribute('aria-disabled') === 'true').toBe(hasContents)
  if (hasContents) expect(action?.textContent).toContain('Archived flows')
})

it('points to Archive when a folder has contents but no visible flows or subfolders', async () => {
  vi.mocked(flowClient.listFlows).mockResolvedValueOnce(create(ListFlowsResponseSchema))
  const { view } = await openFlows(`/flows?folder=${orders}`, 'editor')
  expect(view.get('tbody').text()).toContain('Check Archive')
  expect(view.text()).not.toContain('This folder is empty.')
})

it('reveals recursive search results and keeps the folder when clearing the search', async () => {
  const { view, router } = await openFlows('/flows?q=order')
  expect(view.get('a[href="/flows/process-order"]').text()).toBe('Process order')
  expect(view.text()).toContain('Sales › Orders')
  await router.push(`/flows?folder=${sales}&q=order&subfolders=no`)
  await flushPromises()
  expect(view.text()).toContain('No matching flows.')
  expect(view.get(`[data-folder-id="${orders}"]`).text()).toBe('Orders')
  await view.get('[aria-label="Remove filter: Search: order"]').trigger('click')
  await flushPromises()
  expect(router.currentRoute.value.query.folder).toBe(sales)
  expect(view.find('a[href="/flows/process-order"]').exists()).toBe(false)
})

it('restores a saved branch only on a bare visit and keeps explicit links read-only', async () => {
  vi.mocked(flowClient.getFlowListViews).mockResolvedValue(create(GetFlowListViewsResponseSchema, {
    last: { filters: { folderId: orders, includeSubfolders: true } },
  }))
  const { view } = await openFlows()
  expect(view.get('nav [aria-current]').text()).toBe('Orders')
  expect(view.find('[aria-label="Actions for folder Orders"]').exists()).toBe(false)
  expect(view.find('[aria-label="Select all visible flows"]').exists()).toBe(false)
  const root = await openFlows('/flows?view=folders')
  expect(root.view.get('nav [aria-current]').text()).toBe('Flows')
  const link = await openFlows(`/flows?folder=${sales}`)
  expect(link.view.get('nav [aria-current]').text()).toBe('Sales')
  expect(flowClient.rememberFlowListView).not.toHaveBeenCalled()
})

it.each(['bad', '', `${sales}&folder=${orders}`, '12345678-0000-0000-0000-000000000003'])('blocks unavailable location %s', async (folder) => {
  const { view } = await openFlows(`/flows?folder=${folder}`, 'editor')
  expect(view.get('[role="alert"]').text()).toContain('Folder unavailable')
  expect(view.findAll('button').find((button) => button.text() === 'New flow')?.attributes('disabled')).toBeDefined()
  expect(flowClient.listFlows).not.toHaveBeenCalled()
  expect(flowClient.rememberFlowListView).not.toHaveBeenCalled()
})

it('discards late results during folder navigation and clears data while switching tenants', async () => {
  const { view, router, auth } = await openFlows('/flows', 'editor')
  let finish: (result: ListFlowsResponse) => void = () => { throw new Error('Request never started') }
  vi.mocked(flowClient.listFlows).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve }))
  await router.push(`/flows?folder=${orders}`)
  await flushPromises()
  expect(view.text()).not.toContain('Send email')
  await router.push('/flows?folder=unfiled')
  finish(create(ListFlowsResponseSchema, { flows: [{ name: 'Stale' }] }))
  await flushPromises()
  expect(view.text()).not.toContain('Stale')
  expect(view.text()).toContain('Send email')
  expect(view.find('[data-folder-id]').exists()).toBe(false)
  await view.get('input[aria-label="Select all visible flows"]').setValue(true)
  auth.switchingTenant = 'other'
  await flushPromises()
  expect(view.text()).not.toContain('Send email')
  expect(view.text()).not.toContain('1 selected')
})

it('selects only visible flow rows and drops selection when those rows are hidden', async () => {
  const { view, router } = await openFlows('/flows', 'editor')
  const header = view.get<HTMLInputElement>('input[aria-label="Select all visible flows"]')
  expect(header.element.disabled).toBe(false)
  await header.setValue(true)
  expect(view.text()).toContain('1 selected')
  expect(view.find('input[aria-label="Select flow Process order"]').exists()).toBe(false)

  await router.push(`/flows?folder=${sales}`)
  await flushPromises()
  expect(view.text()).not.toContain('1 selected')
  expect(header.element.checked).toBe(false)
  expect(header.element.disabled).toBe(true)

  await router.push('/flows?view=flat')
  await flushPromises()
  await header.setValue(true)
  expect(view.text()).toContain('2 selected')
  await router.push('/flows?view=flat&q=order')
  await flushPromises()
  expect(header.element.checked).toBe(false)
  expect(view.text()).not.toContain('selected')
})

it('shows default and custom icons without flow selection or Flow health for readers', async () => {
  const { view } = await openFlows('/flows?view=flat')
  expect(view.findAll('tbody a')).toHaveLength(2)
  expect(view.get('a[href="/flows/process-order"] [data-resource-icon="workflow"]').attributes('aria-hidden')).toBe('true')
  expect(view.get('a[href="/flows/send-email"] [data-resource-icon="emoji:📦"]').attributes('aria-hidden')).toBe('true')
  expect(view.find('[aria-label="Select all visible flows"]').exists()).toBe(false)
  expect(view.find('a[href="/flows/health"]').exists()).toBe(false)
})

it('falls back to the workflow glyph when this client does not know the stored icon', async () => {
  vi.mocked(flowClient.listFlows).mockResolvedValueOnce(create(ListFlowsResponseSchema, {
    flows: [{ id: 'later-release', name: 'Later release', icon: 'future-lucide-glyph' }],
  }))
  const { view } = await openFlows('/flows?view=flat')
  const link = view.get('a[href="/flows/later-release"]')
  await vi.waitFor(() => expect(link.find('[data-resource-icon="workflow"]').exists()).toBe(true))
  expect(link.text()).toBe('Later release')
})
