import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { mount, flushPromises } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { describe, expect, it, vi } from 'vitest'

import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { credentialClient, dashboardClient, tableClient } from '@/api/client'
import {
  GetDashboardQueryResultResponseSchema, GetDashboardResponseSchema, PanelQueryStatus, QueryPanelResponseSchema,
  QueryKvPanelsResponseSchema, type QueryKvPanelsResponse,
  type GetDashboardQueryResultResponse, type QueryPanelResponse,
} from '@/gen/wormation/v1/dashboard_pb'
import { panelStarter, richTextPanel } from '@/lib/dashboards'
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
    queryKvPanels: vi.fn(),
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
  it('batches KV panels, ignores range navigation and rechecks expiring values without auto-refresh', async () => {
    setActivePinia(createPinia())
    useAuthStore().user = create(UserSchema, { role: 'viewer', tenantId: 't' })
    await router.push('/dashboards/kv')
    const panels = ['heartbeat', 'other'].map(key => {
      const panel = panelStarter('stat')
      panel.source = { kind: 'kv_store', selections: [{ key }] }
      panel.query.measures = []
      panel.display.stat = { mappings: [{ value: true, show: { label: 'Healthy' } }], thresholds: [], missing: { label: 'No heartbeat' } }
      return panel
    })
    vi.mocked(dashboardClient.getDashboard).mockResolvedValueOnce(create(GetDashboardResponseSchema, {
      dashboard: { id: 'kv', name: 'ERP', revision: 3, definitionJson: JSON.stringify({ version: 5, default_range: { kind: 'today' }, panels }) },
    }))
    const outcome = (present: boolean, expires: boolean) => ({
      status: PanelQueryStatus.READY,
      resultJson: JSON.stringify({
        columns: [{ label: 'ERP', key: 'value', kind: 'boolean', role: 'measure' }], rows: [[present || null]],
        time_zone: 'UTC', kv: [{ kind: 'boolean', updated_at: null, state: present ? 'present' : 'missing', expires_at: expires ? '2027-01-02T12:00:01Z' : null }],
        executed_at: '2027-01-02T12:00:00Z', not_filtered_by_time: true,
      }),
    })
    const read = vi.mocked(dashboardClient.queryKvPanels)
    read.mockResolvedValueOnce(create(QueryKvPanelsResponseSchema, { outcomes: [outcome(true, true), outcome(true, false)] }))
      .mockResolvedValueOnce(create(QueryKvPanelsResponseSchema, { outcomes: [outcome(true, true)] }))
      .mockRejectedValueOnce(new ConnectError('KV access revoked', Code.PermissionDenied))
    vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] })
    const wrapper = mount(DashboardView, { props: { id: 'kv' }, global: { plugins: [router] } })
    try {
      await flushPromises()
      expect(wrapper.text()).toContain('Healthy')
      await router.push('/dashboards/kv?range=last_1h')
      await flushPromises()
      expect(read).toHaveBeenCalledTimes(1)
      expect(read.mock.calls[0]?.[0]).toEqual({ dashboardId: 'kv', expectedRevision: 3, panelIds: panels.map(p => p.id) })
      const visibility = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true)
      await vi.advanceTimersByTimeAsync(1001)
      expect(read).toHaveBeenCalledTimes(1)
      expect(wrapper.get('article').text()).not.toContain('Healthy')
      expect(wrapper.get('article').find('[aria-label="View data"]').exists()).toBe(false)
      visibility.mockRestore()
      document.dispatchEvent(new Event('visibilitychange'))
      await flushPromises()
      expect(read.mock.calls[1]?.[0].panelIds).toEqual([panels[0]?.id])
      expect(wrapper.get('article').text()).toContain('Healthy')
      await vi.advanceTimersByTimeAsync(1001)
      expect(wrapper.get('article').text()).toContain('KV access revoked')
      expect(wrapper.text()).not.toContain('No heartbeat')
      expect(wrapper.get('article').find('[aria-label="View data"]').exists()).toBe(false)
      expect(wrapper.findAll('article')[1]?.text()).toContain('KV access revoked')
      expect(wrapper.text()).not.toContain('Healthy')
      expect(wrapper.find('[aria-label="View data"]').exists()).toBe(false)
    } finally {
      wrapper.unmount()
      vi.useRealTimers()
      read.mockReset()
      vi.restoreAllMocks()
    }
  })

  it('splits oversized batches and isolates a malformed deadline from valid readings', async () => {
    setActivePinia(createPinia())
    useAuthStore().user = create(UserSchema, { role: 'viewer', tenantId: 't' })
    await router.push('/dashboards/split')
    const panels = ['first', 'second', 'third'].map(key => {
      const panel = panelStarter('stat')
      panel.source = { kind: 'kv_store', selections: [{ key }] }
      panel.query.measures = []
      return panel
    })
    vi.mocked(dashboardClient.getDashboard).mockResolvedValueOnce(create(GetDashboardResponseSchema, {
      dashboard: { id: 'split', name: 'ERP', revision: 3, definitionJson: JSON.stringify({ version: 5, default_range: { kind: 'today' }, panels }) },
    }))
    const outcome = (text: string, expires: string | null = null) => ({
      status: PanelQueryStatus.READY,
      resultJson: JSON.stringify({
        columns: [{ label: 'ERP', key: 'value', kind: 'string', role: 'measure' }], rows: [[text]],
        kv: [{ kind: 'string', state: 'present', updated_at: null, expires_at: expires }],
        executed_at: new Date().toISOString(), time_zone: 'UTC',
      }),
    })
    const read = vi.mocked(dashboardClient.queryKvPanels)
    read.mockRejectedValueOnce(new ConnectError('Too large', Code.ResourceExhausted))
      .mockResolvedValueOnce(create(QueryKvPanelsResponseSchema, { outcomes: [outcome('Reading one')] }))
      .mockResolvedValueOnce(create(QueryKvPanelsResponseSchema, { outcomes: [outcome('Expired secret', 'invalid'), outcome('Reading three')] }))
    const wrapper = mount(DashboardView, { props: { id: 'split' }, global: { plugins: [router] } })
    try {
      await flushPromises()
      const ids = panels.map(p => p.id)
      expect(read.mock.calls.map(([r]) => r.panelIds)).toEqual([ids, ids.slice(0, 1), ids.slice(1)])
      expect(wrapper.text()).toContain('Reading one')
      expect(wrapper.text()).toContain('Reading three')
      expect(wrapper.text()).toContain('Invalid KV panel response.')
      expect(wrapper.text()).not.toContain('Expired secret')
      expect(wrapper.findAll('[aria-label^="Panel actions:"]')).toHaveLength(2)
    } finally {
      wrapper.unmount()
      read.mockReset()
    }
  })

  it('keeps redacted panels out of editor and batch requests, and ignores a late result after tenant change', async () => {
    setActivePinia(createPinia())
    const auth = useAuthStore()
    auth.user = create(UserSchema, { role: 'editor', tenantId: 'original' })
    await router.push('/dashboards/partial?edit=1')
    const panel = panelStarter('stat')
    panel.source = { kind: 'kv_store', selections: [] }
    const dashboard = { id: 'partial', name: 'ERP', revision: 3, kvPanelsRedacted: true,
      definitionJson: JSON.stringify({ version: 5, default_range: { kind: 'today' }, panels: [panel] }) }
    vi.mocked(dashboardClient.getDashboard).mockResolvedValueOnce(create(GetDashboardResponseSchema, { dashboard }))
    const read = vi.mocked(dashboardClient.queryKvPanels)
    const wrapper = mount(DashboardView, { props: { id: 'partial' }, global: { plugins: [router] } })
    try {
      await flushPromises()
      expect(wrapper.text()).toContain('KV Store read access required.')
      expect(wrapper.find('[aria-label="Edit panel"]').exists()).toBe(false)
      expect(read).not.toHaveBeenCalled()
      panel.source.selections.push({ key: 'allowed' })
      vi.mocked(dashboardClient.getDashboard).mockResolvedValueOnce(create(GetDashboardResponseSchema, { dashboard: {
        ...dashboard, id: 'allowed', kvPanelsRedacted: false,
        definitionJson: JSON.stringify({ version: 5, default_range: { kind: 'today' }, panels: [panel] }),
      } }))
      let finish: ((response: QueryKvPanelsResponse) => void) | undefined
      read.mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
      await wrapper.setProps({ id: 'allowed' })
      await flushPromises()
      expect(read).toHaveBeenCalledOnce()
      auth.user = create(UserSchema, { role: 'editor', tenantId: 'other' })
      await flushPromises()
      expect(read.mock.calls[0]?.[1]?.signal?.aborted).toBe(true)
      if (!finish) throw Error('Missing KV request')
      finish(create(QueryKvPanelsResponseSchema, { outcomes: [{
        status: PanelQueryStatus.READY,
        resultJson: JSON.stringify({ rows: [['secret']], columns: [{}], kv: [{ state: 'present' }], executed_at: new Date().toISOString() }),
      }] }))
      await flushPromises()
      expect(wrapper.text()).not.toContain('secret')
      expect(wrapper.find('article').exists()).toBe(false)
    } finally {
      wrapper.unmount()
      read.mockReset()
    }
  })

  it('keeps instructions readable when a chart fails and only refreshes the chart', async () => {
    setActivePinia(createPinia())
    useAuthStore().user = create(UserSchema, { role: 'viewer', tenantId: 't' })
    await router.push('/dashboards/mixed?refresh=30')
    const text = { ...richTextPanel(), text: '**Read me**\n\n- [x] Done\n\n{{ $json.secret }}\n\n[bad](javascript:alert)\n\n![alt](https://example.org/pixel)' }
    const chart = panelStarter('bar')
    chart.query.time_column = 'placed'
    vi.mocked(dashboardClient.getDashboard).mockResolvedValueOnce(create(GetDashboardResponseSchema, {
      dashboard: {
        id: 'mixed', name: 'Orders', revision: 1,
        definitionJson: JSON.stringify({ version: 4, default_range: { kind: 'last_7d' }, panels: [text, chart] }),
      },
    }))
    const query = vi.mocked(dashboardClient.queryPanel)
    query.mockResolvedValue(create(QueryPanelResponseSchema, { outcome: {
      status: PanelQueryStatus.FAILED, errorKind: 'missing_permission', errorMessage: 'Access denied',
    } }))
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const wrapper = mount(DashboardView, { props: { id: 'mixed' }, global: { plugins: [router] } })
    try {
      await flushPromises()
      expect(wrapper.text()).toContain('Access denied')
      await wrapper.findAll('button').find(b => b.text() === 'Refresh')?.trigger('click')
      await flushPromises()
      await vi.advanceTimersByTimeAsync(30_000)
      await router.push('/dashboards/mixed?range=last_1h')
      await flushPromises()
      expect(query.mock.calls.map(([req]) => req.panelId)).toEqual(Array(4).fill(chart.id))
      const body = wrapper.get('article')
      expect(body.get('strong').text()).toBe('Read me')
      expect(body.text()).toContain('{{ $json.secret }}')
      expect(body.find('a, img, script, [aria-label="View data"]').exists()).toBe(false)
      expect(body.get('input').attributes('disabled')).toBeDefined()
      expect(body.find('[aria-label="Edit panel"]').exists()).toBe(false)
    } finally {
      wrapper.unmount()
      vi.useRealTimers()
      query.mockReset()
    }
  })

  it('starts with text without loading data sources, running previews or starting refresh', async () => {
    setActivePinia(createPinia())
    useAuthStore().user = create(UserSchema, { role: 'editor', tenantId: 't' })
    await router.push('/dashboards/text?refresh=30')
    vi.clearAllMocks()
    const timer = vi.spyOn(window, 'setInterval')
    const wrapper = mount(DashboardView, { props: { id: 'text' }, global: { plugins: [router] } })
    try {
      await flushPromises()
      await wrapper.findAll('button').find(b => b.text().includes('Rich Text'))?.trigger('click')
      await flushPromises()
      expect(document.body.textContent).toContain('Edit Rich Text')
      expect(tableClient.listTables).not.toHaveBeenCalled()
      expect(credentialClient.listCredentials).not.toHaveBeenCalled()
      expect(dashboardClient.previewPanel).not.toHaveBeenCalled()
      expect(dashboardClient.queryPanel).not.toHaveBeenCalled()
      expect(timer).not.toHaveBeenCalledWith(expect.any(Function), 30_000)
    } finally {
      timer.mockRestore()
      wrapper.unmount()
    }
  })

  it.each([[6, 'rich_text'], [4, 'unknown'], [3, 'rich_text']])('blocks editing unsupported version %s or kind %s', async (version, kind) => {
    setActivePinia(createPinia())
    useAuthStore().user = create(UserSchema, { role: 'editor', tenantId: 't' })
    await router.push('/dashboards/newer?edit=1')
    vi.mocked(dashboardClient.getDashboard).mockResolvedValueOnce(create(GetDashboardResponseSchema, {
      dashboard: {
        id: 'newer', name: 'Orders', revision: 1,
        definitionJson: JSON.stringify({ version, default_range: { kind: 'last_7d' }, panels: [{ ...richTextPanel(), kind }] }),
      },
    }))
    const wrapper = mount(DashboardView, { props: { id: 'newer' }, global: { plugins: [router] } })
    await flushPromises()
    expect(wrapper.get('[role=alert]').text()).toContain('Update the Admin UI')
    expect(wrapper.find('button').exists()).toBe(false)
    wrapper.unmount()
  })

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
    delete panel.hide_header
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
