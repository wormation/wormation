import { create } from '@bufbuild/protobuf'
import { mount, flushPromises } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { describe, expect, it, vi } from 'vitest'

import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { dashboardClient } from '@/api/client'
import {
  GetDashboardQueryResultResponseSchema, GetDashboardResponseSchema, PanelQueryStatus, QueryPanelResponseSchema,
  type GetDashboardQueryResultResponse, type QueryPanelResponse,
} from '@/gen/wormation/v1/dashboard_pb'
import { panelStarter } from '@/lib/dashboards'
import { router } from '@/router'
import { useAuthStore } from '@/stores/auth'

vi.mock('@/api/client', () => ({
  errorMessage: (e: unknown) => String(e),
  dashboardClient: {
    getDashboard: vi.fn().mockResolvedValue({
      dashboard: {
        id: 'd1',
        name: 'Test',
        description: '',
        revision: 1,
        definitionJson: JSON.stringify({
          version: 1,
          default_range: { kind: 'last_7d' },
          panels: [],
        }),
        createdAt: '',
        updatedAt: '',
        databasePanelsRedacted: false,
      },
    }),
    saveDashboard: vi.fn(),
    queryPanel: vi.fn(),
    previewPanel: vi.fn().mockResolvedValue({ outcome: { status: 3, errorMessage: 'Select a table' } }),
    getDashboardQueryResult: vi.fn(),
  },
  tableClient: {
    listTables: vi.fn().mockResolvedValue({ tables: [{ id: 't1', name: 'Orders' }] }),
    getTable: vi.fn().mockResolvedValue({ schema: { columns: [] } }),
  },
  credentialClient: {
    listCredentials: vi.fn().mockResolvedValue({ credentials: [] }),
  },
}))

import DashboardView from './DashboardView.vue'

describe('DashboardView', () => {
  it('retries the current interval after exhausting the database poll limit', async () => {
    setActivePinia(createPinia())
    useAuthStore().user = create(UserSchema, { role: 'operator', tenantId: 't' })
    await router.push('/dashboards/slow?range=last_1h')
    const panel = panelStarter('stat')
    panel.source = { kind: 'database', credential_id: 'c', schema: 'public', table: 'orders' }
    panel.query.time_column = 'placed'
    vi.mocked(dashboardClient.getDashboard).mockResolvedValueOnce(create(GetDashboardResponseSchema, {
      dashboard: {
        id: 'slow', name: 'Orders', revision: 1,
        definitionJson: JSON.stringify({ version: 2, default_range: { kind: 'last_7d' }, panels: [panel] }),
      },
    }))
    const pending = { status: PanelQueryStatus.PENDING, queryId: 'slow' }
    const query = vi.mocked(dashboardClient.queryPanel)
    query.mockResolvedValueOnce(create(QueryPanelResponseSchema, { outcome: pending }))
      .mockResolvedValueOnce(create(QueryPanelResponseSchema, { outcome: {
        status: PanelQueryStatus.READY, resultJson: JSON.stringify({ rows: [['6']], columns: [{ label: 'Count' }] }),
      } }))
    const poll = vi.mocked(dashboardClient.getDashboardQueryResult)
    poll.mockResolvedValue(create(GetDashboardQueryResultResponseSchema, { outcome: pending }))
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    const wrapper = mount(DashboardView, { props: { id: 'slow' }, global: { plugins: [router] } })
    try {
      await flushPromises()
      await vi.advanceTimersByTimeAsync(20_000)
      expect(wrapper.text()).toContain('Query took too long')
      const retry = wrapper.findAll('button').find((button) => button.text() === 'Retry')
      await retry?.trigger('click')
      await flushPromises()
      expect(query.mock.calls[1]?.[0]).toMatchObject({ rangeJson: '{"kind":"last_1h"}', bypassCache: true })
      expect(wrapper.get('dd').text()).toBe('6')
    } finally {
      wrapper.unmount()
      vi.useRealTimers()
      query.mockReset()
      poll.mockReset()
    }
  })

  it('ignores a previous database poll and closes export access on denial', async () => {
    setActivePinia(createPinia())
    useAuthStore().user = create(UserSchema, { role: 'operator', tenantId: 't' })
    await router.push('/dashboards/polls')
    const panel = panelStarter('stat')
    panel.source = { kind: 'database', credential_id: 'c', schema: 'public', table: 'orders' }
    panel.query.time_column = 'placed'
    vi.mocked(dashboardClient.getDashboard).mockResolvedValueOnce(create(GetDashboardResponseSchema, {
      dashboard: {
        id: 'polls', name: 'Orders', revision: 1,
        definitionJson: JSON.stringify({ version: 2, default_range: { kind: 'last_7d' }, panels: [panel] }),
      },
    }))
    const query = vi.mocked(dashboardClient.queryPanel)
    const current = { status: PanelQueryStatus.READY, resultJson: JSON.stringify({
      rows: [['2']], columns: [{ label: 'Count', role: 'measure', kind: 'bigint' }], not_filtered_by_time: false,
    }) }
    query.mockResolvedValueOnce(create(QueryPanelResponseSchema, { outcome: { status: PanelQueryStatus.PENDING, queryId: 'old' } }))
      .mockResolvedValueOnce(create(QueryPanelResponseSchema, { outcome: current }))
      .mockResolvedValueOnce(create(QueryPanelResponseSchema, { outcome: {
        status: PanelQueryStatus.FAILED, errorKind: 'missing_permission', errorMessage: 'Access denied',
      } }))
    let finishPoll: ((response: GetDashboardQueryResultResponse) => void) | undefined
    const poll = new Promise<GetDashboardQueryResultResponse>((resolve) => { finishPoll = resolve })
    vi.mocked(dashboardClient.getDashboardQueryResult).mockReturnValueOnce(poll)
    const wrapper = mount(DashboardView, { props: { id: 'polls' }, global: { plugins: [router] } })
    try {
      await vi.waitFor(() => expect(dashboardClient.getDashboardQueryResult).toHaveBeenCalled(), { timeout: 2000 })
      await router.push('/dashboards/polls?range=last_1h')
      await flushPromises()
      finishPoll?.(create(GetDashboardQueryResultResponseSchema, { outcome: { status: PanelQueryStatus.FAILED, errorMessage: 'Old timeout' } }))
      await flushPromises()
      expect(wrapper.get('dd').text()).toBe('2')
      await wrapper.get('button[aria-label="View data"]').trigger('click')
      await flushPromises()
      expect(document.body.textContent).toContain('Export data')
      await router.push('/dashboards/polls?range=last_6h')
      await flushPromises()
      expect(document.body.textContent).toContain('Access denied')
      expect(document.body.textContent).not.toContain('Export data')
    } finally {
      wrapper.unmount()
      query.mockReset()
    }
  })

  it('limits concurrent requests and discards late results after rapid range changes', async () => {
    setActivePinia(createPinia())
    useAuthStore().user = create(UserSchema, { role: 'editor', tenantId: 't' })
    await router.push('/dashboards/race')
    const panels = Array.from({ length: 6 }, () => {
      const panel = panelStarter('stat')
      panel.query.time_column = 'placed'
      return panel
    })
    vi.mocked(dashboardClient.getDashboard).mockResolvedValueOnce(create(GetDashboardResponseSchema, {
      dashboard: {
        id: 'race', name: 'Orders', revision: 1,
        definitionJson: JSON.stringify({ version: 2, default_range: { kind: 'last_7d' }, panels }),
      },
    }))
    const ready = (count: string) => create(QueryPanelResponseSchema, {
      outcome: {
        status: PanelQueryStatus.READY,
        resultJson: JSON.stringify({ rows: [[count]], columns: [{ label: 'Count' }], not_filtered_by_time: false }),
      },
    })
    const query = vi.mocked(dashboardClient.queryPanel)
    const pending: ((res: QueryPanelResponse) => void)[] = []
    query.mockImplementation(() => new Promise((resolve) => pending.push(resolve)))
    const wrapper = mount(DashboardView, { props: { id: 'race' }, global: { plugins: [router] } })
    try {
      await flushPromises()
      expect(pending).toHaveLength(4)
      await router.push('/dashboards/race?range=last_1h')
      await router.push('/dashboards/race?range=last_6h')
      await flushPromises()
      expect(pending).toHaveLength(4)
      query.mockResolvedValue(ready('6'))
      for (const resolve of pending) resolve(ready('7'))
      await flushPromises()
      expect(query).toHaveBeenCalledTimes(10)
      for (const [req] of query.mock.calls.slice(4)) {
        expect(req.rangeJson).toBe('{"kind":"last_6h"}')
      }
      expect(wrapper.findAll('dd').map((el) => el.text())).toEqual(Array(6).fill('6'))
    } finally {
      wrapper.unmount()
      query.mockReset()
    }
  })

  it('opens the panel editor without crashing when clicking Add panel', async () => {
    setActivePinia(createPinia())
    const auth = useAuthStore()
    auth.user = create(UserSchema, { role: 'editor', tenantId: 't' })
    await router.push('/dashboards/d1')
    const wrapper = mount(DashboardView, {
      props: { id: 'd1' },
      global: { plugins: [router] },
    })
    await flushPromises()
    const addBtn = wrapper.findAll('button').find((b) => b.text().includes('Bar chart'))
    expect(addBtn).toBeTruthy()
    await addBtn!.trigger('click')
    await flushPromises()
    expect(document.body.textContent).toContain('Edit panel')
    // Switch chart types to ensure SimpleSelect options never crash on mount/update.
    for (const label of ['Line', 'Area', 'Pie', 'Funnel', 'Tree', 'Treemap', 'Parallel', 'Radar', 'Table', 'Bar']) {
      const btn = [...document.body.querySelectorAll('button')].find((b) => b.textContent?.trim() === label)
      expect(btn, label).toBeTruthy()
      btn!.click()
      await flushPromises()
    }
    wrapper.unmount()
  })
})
