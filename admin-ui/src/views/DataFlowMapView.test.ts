import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'
import { flowClient } from '@/api/client'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { DataFlowGraphSchema, GetDataFlowMapResponseSchema } from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'
import DataFlowMapView from './DataFlowMapView.vue'

vi.mock('@/api/client', () => ({
  errorMessage: (error: Error) => error.message,
  flowClient: { getDataFlowMap: vi.fn() },
}))
enableAutoUnmount(afterEach)
const get = vi.mocked(flowClient.getDataFlowMap)
const graph = create(DataFlowGraphSchema, {
  id: 'import', name: 'Import', active: true, version: 3n, draftVersion: 4n,
  contacts: [{ systemKey: 'key', systemName: 'MQTT', nodeName: 'Incoming order', nodeId: 'in', role: 'event', operation: 'Event' }],
})
const page = create(GetDataFlowMapResponseSchema, { flows: [graph] })
beforeEach(() => {
  get.mockReset().mockResolvedValue(page)
})

async function show(path = '/flows/data-flow-map?view=routes', role = 'editor') {
  const pinia = createPinia()
  const auth = useAuthStore(pinia)
  auth.user = create(UserSchema, { tenantId: 'tenant', role })
  const empty = { render: () => null }
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/flows', name: 'flows', component: empty },
      { path: '/flows/health', name: 'flow-health', component: empty },
      { path: '/flows/webhooks', name: 'flow-webhooks', component: empty },
      { path: '/flows/updates', name: 'flow-updates', component: empty },
      { path: '/flows/schedules', name: 'flow-schedules', component: empty },
      { path: '/flows/data-flow-map', name: 'data-flow-map', component: DataFlowMapView },
      { path: '/flows/:id', name: 'flow', component: empty },
    ],
  })
  await router.push(path)
  const view = mount(RouterView, { global: { plugins: [pinia, router], stubs: { DataFlowCanvas: true } } })
  await flushPromises()
  async function press(label: string) {
    const button = view.findAll('button').find(b => b.text().includes(label))
    if (!button) throw new Error(`Missing ${label}`)
    await button.trigger('click')
    await flushPromises()
  }
  return { view, auth, router, press }
}

it('continues past sparse pages, supports focus and Back, and keeps viewers at service level', async () => {
  get.mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, { nextCursor: 'second' }))
  const { router, view, press } = await show('/flows/data-flow-map?view=routes&q=Import&active=1', 'viewer')
  expect(get.mock.lastCall?.[0]).toMatchObject({ cursor: 'second', includeConnections: false })
  get.mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, { flows: [{
    id: graph.id, version: graph.version, wires: [{ from: 'in', fromPort: 'main', to: 'save', toPort: 'input1' }],
  }] }))
  await press('Event')
  const selected = view.get('[aria-label="Selection"]')
  expect(selected.text()).toContain('Incoming order')
  expect(selected.text()).toContain('in.main → save.input1')
  expect(selected.text()).toContain('draft v4')
  expect(selected.get('a').attributes('href')).toBe('/flows/import?focusNode=in')
  await press('MQTT')
  expect(router.currentRoute.value.query).toMatchObject({ system: 'key', active: '1' })
  expect(view.text()).toContain('All flows')
  router.back()
  await flushPromises()
  expect(router.currentRoute.value.query).toMatchObject({ q: 'Import', active: '1' })
  expect(get).toHaveBeenCalledTimes(3)
})

it('pauses and resumes a scan, applies filters to later pages and reuses the overview after drill-down', async () => {
  const second = create(DataFlowGraphSchema, { ...graph, id: 'export', name: 'Export', active: false })
  get.mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, { flows: [graph], nextCursor: 'second' }))
    .mockReturnValueOnce(new Promise(() => {}))
    .mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, { flows: [second] }))
  const { view, press, router } = await show()
  expect(get).toHaveBeenCalledTimes(2)
  expect(view.text()).not.toContain('Load more')
  const signal = get.mock.lastCall?.[1]?.signal
  await press('Pause')
  expect(signal?.aborted).toBe(true)
  expect(view.text()).toContain('Paused')
  await router.push({ query: { view: 'routes', q: 'Export' } })
  await press('Resume')
  expect(get.mock.lastCall?.[0]).toMatchObject({ cursor: 'second' })
  expect(view.get('[aria-label="Connections"]').text()).toContain('Export')
  await press('Reset filters')
  expect(view.text()).toContain('Connections (2)')
  await press('Import')
  expect(get.mock.lastCall?.[0]).toMatchObject({ flowId: 'import' })
  await press('All flows')
  expect(view.text()).toContain('Connections (2)')
  expect(get).toHaveBeenCalledTimes(4)
})

it('discards a late response after changing tenant and role', async () => {
  let release: () => void = () => { throw new Error('Missing resolver') }
  const pending = new Promise<typeof page>(resolve => { release = () => resolve(page) })
  get.mockReturnValueOnce(pending).mockResolvedValue(create(GetDataFlowMapResponseSchema))
  const { auth, view } = await show()
  expect(get.mock.lastCall?.[0]).toMatchObject({ includeConnections: true })
  const signal = get.mock.lastCall?.[1]?.signal
  auth.user = create(UserSchema, { role: 'operator', tenantId: 'second' })
  await flushPromises()
  expect(signal?.aborted).toBe(true)
  expect(get.mock.lastCall?.[0]).toMatchObject({ includeConnections: false })
  release()
  await flushPromises()
  expect(view.text()).toContain('No published flows')
  expect(view.text()).not.toContain('Import')
})

it('drops the saved overview if permissions change while inspecting a flow', async () => {
  const { auth, view, press } = await show()
  await press('Import')
  get.mockResolvedValue(create(GetDataFlowMapResponseSchema))
  auth.user = create(UserSchema, { tenantId: 'tenant', role: 'viewer' })
  await flushPromises()
  await press('All flows')
  expect(get.mock.lastCall?.[0]).toMatchObject({ flowId: '', includeConnections: false })
  expect(view.text()).toContain('No published flows')
  expect(view.text()).not.toContain('MQTT')
})

it('filters plugin connections locally and shows the saved export, version and availability', async () => {
  const plugin = { package: 'store', source: 'installed', version: '2.1.0', exportName: 'orders.get', status: 'disabled' }
  get.mockResolvedValue(create(GetDataFlowMapResponseSchema, { flows: [{
    id: 'import', name: 'Import', version: 3n,
    contacts: [{ systemKey: 'key', systemName: 'Plugin · store', nodeName: 'Get order', nodeId: 'get', role: 'unknown', operation: 'Uses', plugin }],
  }] }))
  const { router, view, press } = await show()
  await view.findAll('label').find(l => l.text() === 'Plugins only')?.get('input').setValue(true)
  await flushPromises()
  expect(router.currentRoute.value.query.plugins).toBe('1')
  expect(get).toHaveBeenCalledTimes(1)
  expect(view.get('[aria-label="Connections"]').text()).toContain('orders.get · 2.1.0 · disabled')
  await press('Uses')
  expect(view.get('[aria-label="Selection"]').text()).toContain('Get order · Uses · Direction unknown')
  await press('Show ports')
  expect(get.mock.lastCall?.[0]).toMatchObject({ flowId: 'import' })
})

it('collapses flow warnings, groups repeated messages and counts only filtered flows', async () => {
  const warning = 'Some node metadata is unavailable'
  const unreadable = 'Cannot read this published definition'
  get.mockResolvedValue(create(GetDataFlowMapResponseSchema, {
    routesIncluded: true,
    flows: [
      graph,
      { id: 'a', name: 'Test Discord', warning },
      { id: 'b', name: 'Hello Plugins', warning },
      { id: 'c', name: 'Archive', warning: unreadable },
    ],
  }))
  const { view, press, router } = await show()
  const toggle = view.get('button[aria-expanded]')
  expect(toggle.text()).toBe('3 warnings')
  expect(toggle.attributes('aria-expanded')).toBe('false')
  expect(view.find('#map-warnings').exists()).toBe(false)
  await press('3 warnings')
  expect(toggle.attributes('aria-expanded')).toBe('true')
  const details = view.get('#map-warnings')
  expect(details.isVisible()).toBe(true)
  expect(details.findAll('dt').map(item => item.text())).toEqual([unreadable, warning])
  expect(details.findAll('dd').map(item => item.text())).toEqual(['Archive', 'Hello Plugins, Test Discord'])
  await router.push({ query: { view: 'routes', q: 'Discord' } })
  await flushPromises()
  expect(view.get('button[aria-expanded]').text()).toBe('1 warning')
  expect(view.find('#map-warnings').exists()).toBe(false)
  await press('1 warning')
  expect(view.get('#map-warnings dd').text()).toBe('Test Discord')
  await press('1 warning')
  expect(view.find('#map-warnings').exists()).toBe(false)
  await router.push({ query: { view: 'routes', q: 'Import' } })
  await flushPromises()
  expect(view.text()).not.toContain('warning')
})

it('retries a failed continuation and merges the ports into the published detail', async () => {
  get.mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, { flows: [graph], nextCursor: 'part2' }))
    .mockRejectedValueOnce(new Error('Offline'))
    .mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, { flows: [{
      id: graph.id, version: graph.version, draftVersion: graph.draftVersion, name: graph.name,
      steps: [{ id: 'in', name: 'Incoming order', trigger: true }, { id: 'save' }],
      wires: [{ from: 'in', fromPort: 'main', to: 'save', toPort: 'input1' }],
    }] }))
  const { view, press } = await show('/flows/data-flow-map?flow=import&step=in')
  expect(view.get('[role="alert"]').text()).toContain('Offline')
  expect(view.text()).toContain('Partial map')
  await press('Retry')
  expect(get.mock.lastCall?.[0]).toMatchObject({ flowId: 'import', cursor: 'part2' })
  expect(view.get('[aria-label="Selection"]').text()).toContain('in.main → save.input1')
  expect(view.text()).toContain('Connections (1)')
  expect(view.text()).not.toContain('Partial map')
})

it('waits for route summaries, lists contributors and restores the systems view from steps', async () => {
  const contacts = [...graph.contacts, { nodeId: 'save', nodeName: 'Save order', systemName: 'Warehouse', systemKey: 'db', role: 'write', operation: 'Insert' }]
  const routes = [{ fromNodeId: 'in', fromRole: 'event', toNodeId: 'save', toRole: 'write', directed: true }]
  get.mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, {
    routesIncluded: true, flows: [{ id: 'import', name: 'Import', version: 3n, contacts }], nextCursor: 'routes',
  })).mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, {
    routesIncluded: true, flows: [{ id: 'import', name: 'Import', version: 3n, routes },
      { id: 'batch', name: 'Batch import', version: 1n, contacts, routes }],
  })).mockResolvedValue(create(GetDataFlowMapResponseSchema, {
    routesIncluded: true, flows: [{ id: 'import', name: 'Import', version: 3n, contacts, routes,
      steps: [{ id: 'in' }, { id: 'set', name: 'Prepare order' }, { id: 'save' }] }],
  }))
  const { view, press, router } = await show()
  expect(get.mock.lastCall?.[0]).toMatchObject({ includeRoutes: true, cursor: 'routes' })
  expect(view.text()).toContain('Routes (1)')
  await press('Warehouse')
  const selection = view.get('[aria-label="Selection"]')
  expect(selection.text()).toContain('Batch import')
  expect(selection.text()).toContain('Save order')
  await press('Import · v3')
  expect(view.text()).not.toContain('Prepare order')
  await press('Show steps')
  expect(view.text()).toContain('Prepare order')
  await press('Systems only')
  expect(router.currentRoute.value.query).toEqual({ flow: 'import', view: 'routes' })
  expect(view.text()).not.toContain('Prepare order')
  expect(get).toHaveBeenCalledTimes(3)
})

it('hides isolated systems after other filters, retaining dashed routes and all uses of shared systems', async () => {
  const solo = { nodeId: 'solo', systemName: 'Standalone', systemKey: 'solo', role: 'read' }
  const linked = { nodeId: 'api', systemName: 'Service', systemKey: 'api', role: 'unknown' }
  get.mockResolvedValue(create(GetDataFlowMapResponseSchema, {
    routesIncluded: true, flows: [
      graph,
      { id: 'a', name: 'Relay', contacts: [...graph.contacts, linked, solo],
        routes: [{ fromNodeId: 'in', fromRole: 'event', toNodeId: 'api', toRole: 'unknown' }] },
      { id: 'b', name: 'Monitor', contacts: [solo] },
    ],
  }))
  const { view, router, press } = await show()
  const connected = view.findAll('label').find(l => l.text() === 'Connected only')
  if (!connected) throw new Error('Missing Connected only filter')
  expect(view.get('[role="status"]').text()).toContain('3 systems')
  await connected.get('input').setValue(true)
  await flushPromises()
  expect(router.currentRoute.value.query.connected).toBe('1')
  expect(view.get('[role="status"]').text()).toContain('2 flows')
  expect(view.get('[role="status"]').text()).toContain('2 systems')
  expect(view.text()).toContain('Routes (1)')
  await press('System uses')
  const list = view.get('[aria-label="Connections"]')
  expect(list.text()).toContain('Import')
  expect(list.text()).toContain('Relay')
  expect(list.text()).not.toContain('Standalone')
  await router.push({ query: { view: 'routes', connected: '1', q: 'Service' } })
  await flushPromises()
  expect(view.text()).toContain('Turn off Connected only')
  expect(view.find('[aria-label="Connections"]').exists()).toBe(false)
  await press('Reset filters')
  expect(view.get('[role="status"]').text()).toContain('3 systems')
  expect(get).toHaveBeenCalledTimes(1)
})

it('keeps the single-flow controls and full steps accessible when all systems are isolated', async () => {
  get.mockResolvedValue(create(GetDataFlowMapResponseSchema, {
    routesIncluded: true, flows: [{ id: graph.id, name: graph.name, contacts: graph.contacts, steps: [{ id: 'in', name: 'Incoming order' }] }],
  }))
  const { view, press } = await show('/flows/data-flow-map?flow=import&connected=1')
  expect(view.text()).toContain('Turn off Connected only')
  await press('Show steps')
  expect(view.text()).toContain('Incoming order')
  expect(view.text()).not.toContain('Connected only')
  await press('Systems only')
  expect(view.text()).toContain('Turn off Connected only')
})

it('distinguishes servers without route support from a flow without systems', async () => {
  const { view, press } = await show()
  expect(view.text()).toContain('System routes are unavailable')
  expect(view.text()).not.toContain('Connected only')
  get.mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, {
    routesIncluded: true, flows: [{ id: 'import', name: 'Import', steps: [{ id: 'set', name: 'Only step' }] }],
  }))
  await press('Import')
  expect(view.text()).toContain('No connected systems')
  expect(view.text()).not.toContain('System routes are unavailable')
  await press('Show steps')
  expect(view.text()).toContain('Only step')
})

const warehouse = { systemKey: 'db', systemName: 'PostgreSQL · Warehouse · db', category: 'database', connectionKey: 'c1', connectionName: 'Warehouse', endpoint: 'db.test:5432/shop' }
const orders = { resourceKey: 'orders', resourceName: 'public.orders', resourceKind: 'table' }
const provider = { systemKey: 'llm', systemName: 'AI provider · Models · llm', category: 'ai', role: 'unknown', operation: 'Uses' }
const sharedPage = create(GetDataFlowMapResponseSchema, { routesIncluded: true, flows: [
  { id: 'import', name: 'Import', active: true, version: 1n, contacts: [
    { ...warehouse, ...orders, nodeId: 'save', nodeName: 'Save order', role: 'write', operation: 'Insert' },
    { ...provider, nodeId: 'ai' },
  ] },
  { id: 'export', name: 'Export', active: true, version: 2n, contacts: [
    { ...warehouse, ...orders, connectionKey: 'c2', connectionName: 'Reports', nodeId: 'read', nodeName: 'Read orders', role: 'read', operation: 'Select' },
    { ...provider, nodeId: 'ai' },
    { systemKey: 'solo', systemName: 'https://solo.test', category: 'api', nodeId: 'call', role: 'request', operation: 'Request' },
    { systemKey: 'solo', systemName: 'https://solo.test', category: 'api', nodeId: 'call', role: 'response', operation: 'Possible response' },
  ] },
] })

it('opens on shared systems, explains hidden ones and shows who reads and writes the same table', async () => {
  get.mockResolvedValue(sharedPage)
  const { view, router, press } = await show('/flows/data-flow-map')
  expect(view.get('[role="status"]').text()).toContain('1 shared system')
  expect(view.text()).toContain('AI providers (1 hidden)')
  expect(view.text()).toContain('Show all systems (1 used by one flow)')
  const list = view.get('[aria-label="Shared systems"]')
  expect(list.text()).toContain('2 flows · 1 write · 1 read')
  expect(list.text()).not.toContain('solo.test')
  await press('Warehouse')
  expect(router.currentRoute.value.query.system).toBe('db')
  expect(list.text()).toContain('Same table in 2 flows')
  expect(list.text()).toContain('2 connections lead here: Reports, Warehouse')
  expect(list.text()).not.toContain('Several writers')
  expect(list.get('a').attributes('href')).toBe('/flows/import?focusNode=save')
  await press('public.orders')
  expect(list.text()).toContain('Highlighted')
  router.back()
  await flushPromises()
  expect(router.currentRoute.value.query.system).toBeUndefined()
  await view.findAll('label').find(l => l.text().startsWith('Show all systems'))?.get('input').setValue(true)
  await flushPromises()
  expect(view.get('[aria-label="Shared systems"]').text()).toContain('solo.test')
  await press('Routes')
  expect(router.currentRoute.value.query).toEqual({ view: 'routes' })
  expect(get).toHaveBeenCalledTimes(1)
})

it('becomes shared when a later page arrives and reports a system that is gone', async () => {
  const [first, second] = sharedPage.flows
  get.mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, { flows: [first], nextCursor: 'next' }))
    .mockReturnValueOnce(new Promise(() => {}))
    .mockResolvedValueOnce(create(GetDataFlowMapResponseSchema, { flows: [second] }))
  const { view, press, router } = await show('/flows/data-flow-map?system=old')
  expect(view.get('[role="status"]').text()).toContain('0 shared systems so far')
  expect(view.text()).not.toContain('no longer on the map')
  await press('Pause')
  await press('Resume')
  expect(view.get('[role="status"]').text()).toContain('1 shared system')
  expect(view.get('[role="status"]').text()).not.toContain('so far')
  expect(view.text()).toContain('This system is no longer on the map')
  await press('Show all systems')
  expect(router.currentRoute.value.query.system).toBeUndefined()
  expect(view.text()).not.toContain('no longer on the map')
})

it('tells viewers that shared connections are missing and offers every system if none is shared', async () => {
  const { view, router, press } = await show('/flows/data-flow-map', 'viewer')
  expect(view.text()).toContain('Your role cannot view credentials')
  expect(view.text()).toContain('No system is used by more than one flow')
  await press('Show all systems')
  expect(router.currentRoute.value.query.all).toBe('1')
  expect(view.get('[aria-label="Shared systems"]').text()).toContain('MQTT')
})
