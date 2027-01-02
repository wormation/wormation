import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'

import { dashboardClient, tableClient } from '@/api/client'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { PanelQueryStatus, PreviewPanelResponseSchema } from '@/gen/wormation/v1/dashboard_pb'
import {
  GetTableResponseSchema, InternalColumnKind as Kind, ListTablesResponseSchema, type GetTableResponse,
} from '@/gen/wormation/v1/table_pb'
import { panelStarter, type Panel } from '@/lib/dashboards'
import { useAuthStore } from '@/stores/auth'
import DashboardPanelEditor from './DashboardPanelEditor.vue'

const confirm = vi.hoisted(() => vi.fn())
vi.mock('@/composables/useConfirm', () => ({ useConfirm: () => confirm }))
vi.mock('@/api/client', () => ({
  errorMessage: String,
  dashboardClient: { previewPanel: vi.fn() },
  tableClient: { listTables: vi.fn(), getTable: vi.fn(), listRows: vi.fn() },
  credentialClient: { listCredentials: vi.fn().mockResolvedValue({ credentials: [] }) },
}))
enableAutoUnmount(afterEach)

const schema = (prefix: string) => create(GetTableResponseSchema, { schema: { columns: [
  { id: `${prefix}-placed`, spec: { name: 'Placed', kind: Kind.TIMESTAMP } },
  { id: `${prefix}-channel`, spec: { name: 'Channel', kind: Kind.TEXT } },
] } })

beforeEach(() => {
  setActivePinia(createPinia())
  useAuthStore().user = create(UserSchema, { role: 'editor', tenantId: 't' })
  confirm.mockReset()
  vi.mocked(dashboardClient.previewPanel).mockReset().mockResolvedValue(create(PreviewPanelResponseSchema))
  vi.mocked(tableClient.listTables).mockReset().mockResolvedValue(create(ListTablesResponseSchema, {
    tables: [{ id: 'eu', name: 'Orders', folderId: 'sales' }, { id: 'root', name: 'Orders' }],
    folders: [{ id: 'sales', path: ['Europe', 'Sales'] }],
  }))
  vi.mocked(tableClient.getTable).mockReset().mockImplementation((req) => Promise.resolve(schema(req.tableId ?? '')))
})

async function open(change: (panel: Panel) => void = () => {}, creating = false) {
  const panel = panelStarter('bar')
  change(panel)
  const view = mount(DashboardPanelEditor, {
    props: { open: true, panel, creating, range: { kind: 'last_7d' } },
    global: { stubs: {
      Dialog: { template: '<div><slot /></div>' },
      ...Object.fromEntries(['DialogContent', 'DialogHeader', 'DialogTitle', 'DialogDescription', 'DialogFooter']
        .map((name) => [name, { template: '<div><slot /></div>' }])),
      TablePicker: { name: 'TablePicker', props: ['modelValue', 'options', 'disabled', 'placeholder'], emits: ['update:modelValue'], template: '<i />' },
      ExpressionEditor: true, DashboardChart: true, DashboardTable: true,
    } },
  })
  await flushPromises()
  const click = async (label: string) => {
    const button = view.findAll('button').find((b) => b.text() === label)
    if (!button) throw new Error(`Missing ${label}`)
    await button.trigger('click')
    await flushPromises()
  }
  const saved = async () => {
    await click('Apply panel')
    const panels = view.emitted<[Panel]>('save') ?? []
    return panels[panels.length - 1]![0]
  }
  return { view, click, saved, picker: view.getComponent({ name: 'TablePicker' }) }
}
const pick = async (picker: Awaited<ReturnType<typeof open>>['picker'], id: string) => {
  picker.vm.$emit('update:modelValue', id)
  await flushPromises()
}
const configured = (panel: Panel) => {
  panel.title = 'By channel'
  panel.source = { kind: 'internal_table', table_id: 'eu' }
  panel.query.dimensions = [{ column: 'eu-channel', kind: 'category' }]
  panel.query.time_column = 'eu-placed'
}

test('offers folder paths and preselects nothing', async () => {
  const { picker } = await open()
  expect(tableClient.listTables).toHaveBeenCalledWith({ includeFolders: true })
  expect(picker.props('modelValue')).toBeUndefined()
  expect(picker.props('options')).toMatchObject([
    { value: 'eu', description: 'Europe › Sales' }, { value: 'root', description: 'Unfiled' },
  ])
  await pick(picker, 'eu')
  expect(confirm).not.toHaveBeenCalled()
})

test('switches to ordered KV selections and preserves them when a chart switch is cancelled', async () => {
  const { view, click } = await open(panel => Object.assign(panel, panelStarter('table')))
  await click('KV Store')
  expect(view.text()).toContain('Current value')
  expect(view.text()).not.toContain('Time column')
  const key = 'input[placeholder="erp.sync"]'
  await view.get(key).setValue('erp.sync')
  await click('Add key')
  await view.findAll(key)[1]?.setValue('erp.pending')
  await view.get('[aria-label="Move key up"]:enabled').trigger('click')
  const keys = () => view.findAll<HTMLInputElement>(key).map(field => field.element.value)
  expect(keys()).toEqual(['erp.pending', 'erp.sync'])
  confirm.mockResolvedValueOnce(false)
  await click('Internal Table')
  expect(keys()).toEqual(['erp.pending', 'erp.sync'])
  confirm.mockResolvedValueOnce(false)
  await click('Gauge')
  expect(keys()).toEqual(['erp.pending', 'erp.sync'])
  confirm.mockResolvedValueOnce(true)
  await click('Gauge')
  expect(keys()).toEqual(['erp.pending'])
  expect(view.text()).toContain('Minimum')
  await click('Single value')
  expect(view.text()).toContain('Single value formatting')
  await click('Bar')
  expect(keys()).toEqual(['erp.pending'])
})

test('new Single values hide their headers until the author chooses a preference', async () => {
  const { view, click, saved } = await open(panel => Object.assign(panel, panelStarter('gauge')), true)
  const header = () => view.get<HTMLInputElement>('#hide-panel-header')
  await click('Single value')
  expect(header().element.checked).toBe(true)
  await click('Gauge')
  expect(header().element.checked).toBe(false)
  await click('Single value')
  await header().setValue(false)
  await click('Gauge')
  await click('Single value')
  expect((await saved()).hide_header).toBe(false)
})

test('Last value is confined to Single value and clears its sort when switching measures', async () => {
  const { view, click, saved } = await open(panel => {
    Object.assign(panel, panelStarter('stat'))
    panel.source = { kind: 'internal_table', table_id: 'eu' }
    panel.query.measures = [{ op: 'last', column: 'eu-channel' }]
    panel.query.sort = [{ field: 'eu-placed', direction: 'desc' }]
  })
  const measure = () => view.findAllComponents(SimpleSelect).find(s => s.props('options').some(o => o.value === 'count_rows'))
  expect(measure()?.props('options')).toContainEqual(expect.objectContaining({ value: 'last' }))
  confirm.mockResolvedValueOnce(false)
  await click('Gauge')
  expect(view.text()).toContain('Tie-breaker')
  measure()?.vm.$emit('update:modelValue', 'count_rows')
  await flushPromises()
  expect(await saved()).toMatchObject({ query: { measures: [{ op: 'count_rows' }], sort: [] } })
  await click('Gauge')
  expect(measure()?.props('options').some(o => o.value === 'last')).toBe(false)
})

test('a Single value measure label can be edited and cleared without changing the source', async ({ onTestFinished }) => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  onTestFinished(() => { vi.useRealTimers() })
  vi.mocked(dashboardClient.previewPanel).mockResolvedValue(create(PreviewPanelResponseSchema, {
    outcome: { status: PanelQueryStatus.READY, resultJson: JSON.stringify({ columns: [{ label: 'Channel' }], rows: [['Web']] }) },
  }))
  const { view, saved } = await open(panel => {
    Object.assign(panel, panelStarter('stat'))
    panel.source = { kind: 'internal_table', table_id: 'eu' }
    panel.query.measures = [{ op: 'last', column: 'eu-channel', label: 'Channel' }]
  })
  const label = view.get<HTMLInputElement>('#measure-label-0')
  expect(label.element.value).toBe('Channel')
  await label.setValue('Sales channel')
  await vi.runOnlyPendingTimersAsync()
  expect((await saved()).query.measures).toEqual([{ op: 'last', column: 'eu-channel', label: 'Sales channel' }])
  await label.setValue('  ')
  await vi.runOnlyPendingTimersAsync()
  expect((await saved()).query.measures).toEqual([{ op: 'last', column: 'eu-channel' }])
})

test('custom height accepts small sizes and clamps only after entry', async () => {
  const { view, saved } = await open(configured)
  const height = view.get<HTMLInputElement>('#dashboard-height')
  await height.setValue('96')
  expect((await saved()).height_px).toBe(96)
  await height.setValue('10')
  expect((await saved()).height_px).toBe(80)
  await height.setValue('')
  expect((await saved()).height_px).toBeUndefined()
})

test('asks before clearing settings that belong to the old table', async () => {
  const { picker, saved } = await open(configured)
  await pick(picker, 'eu')
  expect(confirm).not.toHaveBeenCalled()
  confirm.mockResolvedValueOnce(false)
  await pick(picker, 'root')
  expect(await saved()).toMatchObject({ source: { table_id: 'eu' }, query: { time_column: 'eu-placed' } })
  confirm.mockResolvedValueOnce(true)
  await pick(picker, 'root')
  const panel = await saved()
  expect(panel).toMatchObject({ title: 'By channel', chart: { kind: 'bar' }, source: { table_id: 'root' } })
  expect(panel.query.time_column).toBeUndefined()
  expect(panel.query.dimensions).toEqual([{ column: '', kind: 'category' }])
})

test('keeps a missing table and tells a failed load from an empty list', async () => {
  vi.mocked(tableClient.listTables).mockRejectedValueOnce(new Error('offline'))
  const { view, click, picker, saved } = await open((panel) => {
    configured(panel)
    panel.source = { kind: 'internal_table', table_id: 'deleted' }
  })
  expect(view.get('[role="alert"]').text()).toContain('offline')
  expect(picker.props('disabled')).toBe(true)
  await click('Retry')
  expect(view.find('[role="alert"]').exists()).toBe(false)
  expect(picker.props('options')).toContainEqual({ value: 'deleted', label: 'Unavailable table' })
  expect((await saved()).query.time_column).toBe('eu-placed')
})

test('ignores the columns of a table that is no longer selected', async () => {
  let finish: (value: GetTableResponse) => void = () => {}
  vi.mocked(tableClient.getTable).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve }))
  const { view, picker } = await open()
  await pick(picker, 'eu')
  await pick(picker, 'root')
  finish(schema('eu'))
  await flushPromises()
  const values = view.findAllComponents(SimpleSelect).flatMap((c) => c.props('options').map((o) => o.value))
  expect(values).toContain('root-placed')
  expect(values).not.toContain('eu-placed')
})

test('groups a date column by hour of day and back', async () => {
  const { click, saved } = await open((panel) => {
    configured(panel)
    panel.query.dimensions = [{ column: 'eu-placed', kind: 'category' }]
  })
  await click('Hour of day')
  expect((await saved()).query.dimensions).toEqual([{
    column: '', kind: 'expression', expression: '{{ $json.Placed.formatDate("%H") }}', columns: { Placed: 'eu-placed' },
  }])
  await click('Hour on the timeline')
  const { query } = await saved()
  expect(query).toMatchObject({ bucket: 'hour', dimensions: [{ column: 'eu-placed', kind: 'time_bucket' }] })
})

test('keeps an expression when switching between charts that support it', async () => {
  const dimension = { column: '', kind: 'expression' as const, expression: '{{ $json.Old.trim() }}', columns: { Old: 'eu-channel' }, label: 'Way' }
  const { click, saved } = await open((panel) => {
    configured(panel)
    panel.query.dimensions = [dimension]
  })
  for (const chart of ['Pie', 'Funnel', 'Treemap', 'Bar']) await click(chart)
  expect((await saved()).query.dimensions).toEqual([
    { ...dimension, expression: '{{ $json.Channel.trim() }}', columns: { Channel: 'eu-channel' } },
  ])
})
