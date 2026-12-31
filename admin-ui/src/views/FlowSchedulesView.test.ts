import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { afterEach, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'
import { flowClient } from '@/api/client'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { ListSchedulesResponseSchema } from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'
import FlowSchedulesView from './FlowSchedulesView.vue'

vi.mock('@/api/client', () => ({
  flowClient: { listSchedules: vi.fn() },
  errorMessage: (error: Error) => error.message,
}))
enableAutoUnmount(afterEach)
const list = vi.mocked(flowClient.listSchedules)
const empty = create(ListSchedulesResponseSchema)
const result = create(ListSchedulesResponseSchema, {
  schedules: [{ flowName: 'Orders', flowId: 'flow', version: 3n, draftVersion: 4n, nodeId: 'daily', state: 'inactive', timezone: 'UTC', expression: '0 9 * * *' }],
  nextCursor: 'next',
})

async function show(path = '/flows/schedules', role = 'viewer') {
  const pinia = createPinia()
  const auth = useAuthStore(pinia)
  auth.user = create(UserSchema, { tenantId: 'tenant', role })
  const stub = { render: () => null }
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/flows', name: 'flows', component: stub },
      { path: '/flows/health', name: 'flow-health', component: stub },
      { path: '/flows/webhooks', name: 'flow-webhooks', component: stub },
      { path: '/flows/updates', name: 'flow-updates', component: stub },
      { path: '/flows/data-flow-map', name: 'data-flow-map', component: stub },
      { path: '/flows/schedules', name: 'flow-schedules', component: FlowSchedulesView },
      { path: '/flows/:id', name: 'flow', component: stub },
      { path: '/executions', name: 'executions', component: stub },
    ],
  })
  await router.push(path)
  const view = mount(RouterView, { global: { plugins: [pinia, router] } })
  await flushPromises()
  return { view, router, auth }
}

const historyPath = '/flows/schedules?view=history&end=2026-03-04T10:00:00Z&zone=UTC'
const run = { id: 'first', nodeName: 'Import', status: 'succeeded', createdAt: '2026-03-04T09:00:00Z' }
const historyResult = create(ListSchedulesResponseSchema, {
  historyAvailable: true, historyExpired: true, serverTime: '2026-03-04T10:00:00Z',
  schedules: [{ flowName: 'Orders', flowId: 'flow', nodeId: 'daily', nodeName: 'Import', state: 'historical',
    runs: [{ firstAt: run.createdAt, until: '2026-03-04T10:00:00Z', count: 2, outcomes: { succeeded: 1, failed: 1 } }] }],
})

it('does not request run history for a viewer even with a direct URL', async () => {
  list.mockReset().mockResolvedValue(result)
  const { view } = await show(historyPath)
  expect(list.mock.lastCall?.[0]).toMatchObject({ activity: '', outcome: '', state: 'active' })
  expect(view.find('[aria-label="Activity"]').exists()).toBe(false)
  expect(view.text()).not.toContain('History')
  expect(view.find('[aria-label="Schedule timeline"]').exists()).toBe(true)
})

it('preserves old history links, shows retention and pages mixed outcomes for the selected trigger', async () => {
  list.mockReset().mockResolvedValueOnce(historyResult)
    .mockResolvedValueOnce(create(ListSchedulesResponseSchema, { executions: [run], nextCursor: 'older' }))
    .mockResolvedValueOnce(create(ListSchedulesResponseSchema, { executions: [{ ...run, id: 'bad', status: 'failed' }] }))
    .mockResolvedValue(historyResult)
  const { view, router } = await show(historyPath, 'operator')
  expect(list.mock.calls[0]?.[0]).toMatchObject({
    activity: 'executed', outcome: '', state: '', from: '2026-03-03T10:00:00.000Z', to: '2026-03-04T10:00:00.000Z',
  })
  expect(view.text()).toContain('2 runs')
  expect(view.text()).toContain('records in this period have expired')
  await view.get('[aria-label^="Import: 1 succeeded, 1 failed"]').trigger('click')
  await flushPromises()
  expect(document.body.querySelector('a[href="/flows/flow?run=first"]')).toBeTruthy()
  const older = Array.from(document.querySelectorAll('button')).find(b => b.textContent.trim() === 'Older runs')
  if (!older) throw Error('Missing history pager')
  older.click()
  await flushPromises()
  expect(list.mock.lastCall?.[0]).toMatchObject({ activity: 'runs', flowId: 'flow', nodeId: 'daily',
    cursor: 'older', from: run.createdAt, to: '2026-03-04T10:00:00Z' })
  expect(document.body.querySelector('a[href="/flows/flow?run=bad"]')).toBeTruthy()
  await router.push(`${historyPath}&range=6&outcome=failed&find=cleanup`)
  await flushPromises()
  expect(list.mock.lastCall?.[0]).toMatchObject({ search: 'cleanup', outcome: 'failed', from: '2026-03-04T04:00:00.000Z' })
})

it('combines recorded and projected activity on the same row and calendar date', async () => {
  const data = create(ListSchedulesResponseSchema, {
    historyAvailable: true, serverTime: historyResult.serverTime,
    schedules: [{ flowName: 'Orders', flowId: 'flow', nodeId: 'sync', state: 'scheduled',
      runs: [{ firstAt: run.createdAt, count: 502, outcomes: { succeeded: 501, failed: 1 } }],
      starts: [{ firstAt: '2026-03-04T11:00:00Z', count: 3 }] }],
  })
  list.mockReset().mockResolvedValue(data)
  const { view, router } = await show('/flows/schedules', 'operator')
  const request = list.mock.calls[0][0]
  expect(request.activity).toBe('all')
  expect(request.state).toBe('active')
  expect(Date.parse(request.to ?? '') - Date.parse(request.from ?? '')).toBe(86400000)
  expect(Math.abs(Date.parse(request.to ?? '') - Date.now() - 6 * 3600000)).toBeLessThan(5000)
  expect(view.text()).toContain('502 runs')
  expect(view.text()).toContain('3 upcoming')
  expect(view.get('[aria-label^="sync: 501 succeeded"]').text()).toBe('502')
  expect(view.get('[aria-label^="sync: 3 scheduled"]').text()).toBe('3')
  for (const scale of ['day', 'week', 'month']) {
    await router.push(`/flows/schedules?view=${scale}&zone=UTC&at=${run.createdAt}&slot=${run.createdAt}`)
    await flushPromises()
    expect(view.get('[aria-label="Schedule calendar"]').text()).toContain('Latest failure')
    if (scale === 'month') {
      expect(view.get('aside').text()).toContain('502 runs · 1 failed · 3 upcoming from 1 schedule')
      expect(view.get('aside').text()).toContain('501 succeeded, 1 failed')
    }
  }
  await view.get('[aria-label="Filter failed runs"]').trigger('click')
  await flushPromises()
  expect(list.mock.lastCall?.[0]).toMatchObject({ activity: 'executed', outcome: 'failed', granularity: 'month' })
})

it('cancels the old tenant history and can retry a failed request', async () => {
  list.mockReset().mockReturnValueOnce(new Promise(() => {}))
    .mockRejectedValueOnce(new Error('offline')).mockResolvedValue(historyResult)
  const { view, auth } = await show(historyPath, 'operator')
  auth.user = create(UserSchema, { tenantId: 'second', role: 'operator' })
  await flushPromises()
  expect(list.mock.calls[0]?.[1]?.signal?.aborted).toBe(true)
  expect(view.get('[role=alert]').text()).toContain('offline')
  await view.get('[role=alert] button').trigger('click')
  await flushPromises()
  expect(view.text()).toContain('2 runs')
})

it('defaults to active, offers all states when empty and keeps the choice on the calendar', async () => {
  list.mockReset().mockResolvedValue(empty)
  const { view, router } = await show()
  expect(list.mock.lastCall?.[0].state).toBe('active')
  expect(view.text()).toContain('No active schedules')
  const all = view.findAll('button').find(button => button.text() === 'Show all states')
  if (!all) throw Error('Missing all states shortcut')
  await all.trigger('click')
  await flushPromises()
  expect(router.currentRoute.value.query.state).toBe('all')
  expect(list.mock.lastCall?.[0].state).toBe('')
  expect(view.text()).toContain('No published schedules')
  await router.push('/flows/schedules?view=month&state=all')
  await flushPromises()
  expect(list.mock.lastCall?.[0]).toMatchObject({ state: '', granularity: 'month' })
  await router.push('/flows/schedules?view=week')
  await flushPromises()
  expect(list.mock.lastCall?.[0]).toMatchObject({ state: 'active', granularity: 'week' })
})

it('distinguishes an empty tenant, empty filters and a failed request, then retries', async () => {
  list.mockReset().mockResolvedValueOnce(empty).mockResolvedValueOnce(empty)
    .mockRejectedValueOnce(new Error('offline')).mockResolvedValue(result)
  const { view, router } = await show('/flows/schedules?state=all')
  expect(view.text()).toContain('No published schedules')
  await router.push('/flows/schedules?q=missing')
  await flushPromises()
  expect(view.text()).toContain('No schedules match')
  await router.push('/flows/schedules?state=inactive')
  await flushPromises()
  expect(list.mock.lastCall?.[0].state).toBe('inactive')
  expect(view.get('[role=alert]').text()).toContain('offline')
  await view.get('[role=alert] button').trigger('click')
  await flushPromises()
  expect(view.text()).toContain('No upcoming starts')
  expect(view.text()).toContain('Every day at 09:00 in UTC')
  await view.get('[aria-label="Inspect daily in Orders"]').trigger('click')
  await flushPromises()
  expect(document.body.textContent).toContain('absent from this draft')
  expect(document.body.querySelector('a[href="/flows/flow"]')).toBeTruthy()
  expect(document.body.textContent).not.toContain('Schedule executions')
})

it('aborts obsolete requests and retains the selected window across pages', async () => {
  let release: (response: typeof result) => void = () => {}
  list.mockReset().mockReturnValueOnce(new Promise(resolve => { release = resolve })).mockResolvedValue(result)
  const { view, router } = await show()
  await router.push('/flows/schedules?view=week&zone=Europe%2FBerlin&at=2035-01-02T12:00Z')
  await flushPromises()
  expect(list.mock.calls[0]?.[1]?.signal?.aborted).toBe(true)
  release(empty)
  await flushPromises()
  expect(view.find('[aria-label="Schedule calendar"]').exists()).toBe(true)
  await router.replace({ query: { ...router.currentRoute.value.query, measure: 'schedules', slot: '2035-01-02T14:00Z' } })
  await flushPromises()
  expect(list).toHaveBeenCalledTimes(2)
  expect(view.get('aside').text()).toContain('No upcoming starts here')
  const next = view.findAll('button').find(button => button.text() === 'Next page')
  if (!next) throw new Error('Missing pager')
  await next.trigger('click')
  await flushPromises()
  expect(list.mock.lastCall?.[0]).toMatchObject({
    cursor: 'next', state: 'active', granularity: 'week', timezone: 'Europe/Berlin',
    from: '2034-12-31T23:00:00.000Z', to: '2035-01-07T23:00:00.000Z',
  })
})

it('hides a trigger locally across refreshes and restores it when the page changes', async () => {
  const at = '2035-01-02T08:00:00Z'
  list.mockReset().mockImplementation(async () => create(ListSchedulesResponseSchema, {
    schedules: [{
      flowId: 'flow', flowName: 'Orders', nodeId: 'sync', state: 'scheduled',
      starts: [{ firstAt: at, count: 12 }],
    }], nextCursor: 'another',
  }))
  const { view, router } = await show()
  await router.push(`/flows/schedules?view=week&zone=UTC&at=${at}`)
  await flushPromises()
  await view.get('[aria-label="Hide sync in Orders from calendar"]').trigger('click')
  await flushPromises()
  expect(list).toHaveBeenCalledTimes(2)
  expect(view.get('aside').text()).toContain('No upcoming starts here')
  await view.findAll('button').find(b => b.text() === 'Refresh')?.trigger('click')
  await flushPromises()
  expect(list).toHaveBeenCalledTimes(3)
  expect(view.text()).toContain('0 starts')
  expect(view.get('details').text()).not.toContain('sync')
  await router.push({ query: { ...router.currentRoute.value.query, after: 'another' } })
  await flushPromises()
  expect(view.text()).not.toContain('Hidden from calendar')
  expect(view.get('aside').text()).toContain('12 starts from 1 schedule')
})

it('labels lower bounds and follows the exact continuation inside a grouped mark', async () => {
  const firstAt = '2035-01-02T08:00:00Z'
  const until = '2035-01-02T08:30:00Z'
  const nextFrom = '2035-01-02T08:01:40Z'
  const page = (firstAt: string, count: number, nextFrom = '') => create(ListSchedulesResponseSchema, {
    schedules: [{
      flowId: 'flow', nodeId: 'sync', expression: '* * * * * *', timezone: 'UTC', state: 'scheduled',
      starts: [{ firstAt, until, count }], nextFrom,
    }],
  })
  list.mockReset().mockResolvedValueOnce(empty).mockResolvedValueOnce(page(firstAt, 100))
    .mockResolvedValueOnce(page(firstAt, 1, nextFrom)).mockResolvedValueOnce(page(nextFrom, 1))
  const { view, router } = await show()
  await router.push(`/flows/schedules?zone=UTC&at=${firstAt}`)
  await flushPromises()
  expect(view.text()).toContain('100+ starts')
  await view.get('[aria-label^="sync: 100+"]').trigger('click')
  await flushPromises()
  const next = Array.from(document.querySelectorAll('button')).find(b => b.textContent.trim() === 'Next starts')
  if (!next) throw new Error('Missing continuation')
  next.click()
  await flushPromises()
  expect(list.mock.lastCall?.[0]).toMatchObject({
    flowId: 'flow', nodeId: 'sync', granularity: 'exact', from: nextFrom, to: until,
  })
  expect(document.body.querySelector('button[aria-pressed=true]')?.textContent).toContain('08:01:40')
})
