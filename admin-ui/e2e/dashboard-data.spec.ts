import { execFileSync } from 'node:child_process'
import { readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DashboardService, PanelQueryStatus } from '../src/gen/wormation/v1/dashboard_pb'
import { InternalColumnKind as Kind } from '../src/gen/wormation/v1/table_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { panelStarter } from '../src/lib/dashboards'
import { tableFixture } from './tables'
import { releaseTestTenants } from './tenant-fixture'
import { createTestTransport } from './transport'

test.use({ trace: 'off' })
test('zoom order counts, export the interval and go back', async ({ page, baseURL, request }) => {
  const date = '2026-06-01T'
  const { tableId, id, auth } = await tableFixture(page, baseURL, 'Order history',
    [['Placed', Kind.TIMESTAMP], ['Note', Kind.TEXT], ['Amount', Kind.BIGINT]],
    ['09:59', '10:00', '11:59', '12:00'].map((time, i) => ({ Placed: `${date}${time}:00Z`, Note: time, Amount: ['12', '96', '42', '18'][i] })))
  await expect(page.getByRole('heading', { name: 'Order history' })).toBeVisible()
  const api = createClient(DashboardService, createTestTransport(baseURL ?? ''))
  const area = panelStarter('area')
  const stat = panelStarter('stat')
  const table = panelStarter('table')
  stat.title = 'Paid orders'
  area.title = 'Hourly revenue'
  table.title = 'Order times'
  table.width = 8
  stat.width = 4
  const allOrders = panelStarter('stat')
  allOrders.title = 'All orders'
  allOrders.source = { kind: 'internal_table', table_id: tableId }
  const panels = [area, stat, table]
  for (const panel of panels) {
    panel.source = { kind: 'internal_table', table_id: tableId }
    panel.query.time_column = id('Placed')
  }
  area.query.dimensions = [{ kind: 'time_bucket', column: id('Placed') }]
  area.query.measures = [{ op: 'sum', column: id('Amount') }]
  area.display.unit = 'EUR'
  area.query.bucket = 'hour'
  table.query.columns = [id('Note')]
  panels.push(allOrders)
  const range = { kind: 'custom', start: `${date}09:00:00.123456Z`, end: `${date}13:00:00Z` }
  const definitionJson = JSON.stringify({ version: 2, default_range: range, time_zone: 'UTC', panels })
  const { dashboard } = await api.saveDashboard({ name: 'Order activity', definitionJson }, auth)
  if (!dashboard) throw new Error('Dashboard missing')
  const accounts = createClient(AuthService, createTestTransport(baseURL ?? ''))
  for (const canRead of [true, false]) {
    const scopes = canRead ? ['dashboards:read', 'tables:read'] : ['dashboards:read']
    const grant = await accounts.issueApiToken({ name: `Dashboard ${canRead}`, scopes }, auth)
    const headers = { Authorization: `Bearer ${grant.token}` }
    try {
      const { outcome } = await api.queryPanel({
        dashboardId: dashboard.id, panelId: area.id, rangeJson: JSON.stringify(range),
      }, { headers })
      const reply = await request.post('/mcp', {
        headers: { ...headers, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
        data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: {
          name: 'query_dashboard_panel', arguments: { dashboard_id: dashboard.id, panel_id: area.id, range },
        } },
      })
      if (canRead) {
        const result: unknown = JSON.parse(outcome?.resultJson ?? '')
        if (!result || typeof result !== 'object' || !('rows' in result) || !('bucket_bounds' in result)) throw new Error('Missing buckets')
        expect(await reply.json()).toMatchObject({ result: { structuredContent: {
          status: 'ready', result: { rows: result.rows, bucket_bounds: result.bucket_bounds },
        } } })
      } else {
        expect(outcome?.errorKind).toBe('missing_permission')
        expect(await reply.json()).toMatchObject({ result: { structuredContent: { status: 'failed', error_kind: 'missing_permission' } } })
      }
    } finally {
      await accounts.revokeApiToken({ id: grant.metadata?.id }, auth)
    }
  }
  await page.goto(`/dashboards/${dashboard.id}`)
  const filtered = page.getByRole('article').filter({ hasText: stat.title })
  await expect(filtered.locator('dd')).toHaveText('4')
  const chart = page.getByRole('article').filter({ hasText: area.title })
  await expect(chart.locator('[role="img"] svg')).toBeVisible()
  await chart.getByText('Select time range').click()
  await chart.getByLabel('First bucket').selectOption('1')
  await chart.getByLabel('Last bucket').selectOption('2')
  await expect(chart.getByLabel('Last bucket')).toHaveValue('2')
  if (process.env.GUIDE_SCREENSHOTS === '1') {
    await page.setViewportSize({ width: 1120, height: 900 })
    await expect(chart.locator('[role="img"] svg')).toHaveAttribute('width', '1054')
    await expect(chart.locator('[role="img"] + div')).toHaveCSS('width', /^48\d(?:\.\d+)?px$/)
    await chart.screenshot({ path: resolve(import.meta.dirname, '../public/help-screenshots/dashboard-range.png') })
  }
  await chart.getByLabel('Last bucket').focus()
  await page.keyboard.press('Tab')
  await page.keyboard.press('Tab')
  await expect(chart.getByText('Apply to dashboard')).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(filtered.locator('dd')).toHaveText('2')
  await expect(page.getByRole('article').filter({ hasText: allOrders.title }).locator('dd')).toHaveText('4')
  expect(new URL(page.url()).searchParams.get('start')).toBe(`${date}10:00:00Z`)
  expect(new URL(page.url()).searchParams.get('end')).toBe(`${date}12:00:00Z`)
  const records = page.getByRole('article').filter({ hasText: table.title })
  await expect(records.locator('tbody tr')).toHaveCount(2)
  const dialog = page.getByRole('dialog')
  await filtered.getByLabel('View data').click()
  for (const format of ['JSON', 'CSV']) {
    const pending = page.waitForEvent('download')
    await dialog.getByRole('button', { name: format, exact: true }).click()
    const content = await readFile(await (await pending).path(), 'utf8')
    if (format === 'JSON') expect(JSON.parse(content)).toMatchObject({ rows: [['2']] })
    else expect(content.split('\r\n').slice(1)).toEqual(['2'])
  }
  await page.keyboard.press('Escape')
  await records.getByLabel('View data').click()
  await dialog.getByRole('button', { name: 'Note' }).click()
  for (const format of ['JSON', 'CSV']) {
    const pending = page.waitForEvent('download')
    await dialog.getByRole('button', { name: format, exact: true }).click()
    const file = await pending
    const content = await readFile(await file.path(), 'utf8')
    if (format === 'JSON') expect(JSON.parse(content)).toMatchObject({ rows: [['11:59'], ['10:00']] })
    else expect(content).toBe('Note\r\n11:59\r\n10:00')
  }
  await page.keyboard.press('Escape')
  await page.goBack()
  await expect(filtered.locator('dd')).toHaveText('4')
  await expect(page.getByLabel('Range start')).toHaveAttribute('title', range.start)
  await chart.getByText('Select time range').click()
  const plot = chart.locator('[role="img"]')
  await plot.scrollIntoViewIfNeeded()
  const rect = await plot.boundingBox()
  if (!rect) throw new Error('Chart not visible')
  await page.mouse.move(rect.x + rect.width * 0.4, rect.y + 48)
  await page.mouse.down()
  await page.mouse.move(rect.x + rect.width * 0.65, rect.y + 48, { steps: 10 })
  await page.mouse.up()
  await expect(chart.getByLabel('First bucket')).toHaveValue('1')
  await expect(chart.getByLabel('Last bucket')).toHaveValue('2')
  await chart.getByText('Cancel').click()
  await page.goForward()
  await expect(filtered.locator('dd')).toHaveText('2')
  await page.getByText('Reset range').click()
  await expect(filtered.locator('dd')).toHaveText('4')
  await expect(page.getByLabel('Range start')).toHaveAttribute('title', range.start)
  expect(new URL(page.url()).searchParams.get('start')).toBe(range.start)
})

test('all twelve panels render and export on a narrow screen', async ({ page, baseURL }, testInfo) => {
  const errors: string[] = []
  page.on('pageerror', (err) => errors.push(err.message))
  const { tableId, id, auth } = await tableFixture(page, baseURL, 'Order channels',
    [['Placed', Kind.TIMESTAMP], ['Channel', Kind.TEXT], ['Country', Kind.TEXT], ['Sales', Kind.BIGINT]],
    ['Store', 'Web', 'Store', 'Web'].map((Channel, i) => ({
      Placed: `2026-06-01T1${i % 2}:0${i}:00Z`, Channel, Country: i < 2 ? 'Italy' : 'Spain',
      Sales: ['10', '11', '9007199254740992', '9007199254740993'][i],
    })))
  await expect(page.getByRole('heading', { name: 'Order channels' })).toBeVisible()
  const api = createClient(DashboardService, createTestTransport(baseURL ?? ''))
  const panels = (['stat', 'bar', 'line', 'area', 'pie', 'table', 'gauge', 'funnel', 'tree', 'treemap', 'parallel', 'radar'] as const).map((kind) => {
    const panel = panelStarter(kind)
    panel.title = `Orders by ${kind}`
    panel.source = { kind: 'internal_table', table_id: tableId }
    panel.query.time_column = id('Placed')
    if (kind === 'table') {
      panel.chart = { kind, page_size: 2 }
      panel.query.columns = [id('Sales')]
      panel.query.sort = [{ field: id('Sales'), direction: 'asc' }]
    } else if (kind === 'line' || kind === 'area') {
      panel.query.dimensions = [{ column: id('Placed'), kind: 'time_bucket' }]
      panel.query.bucket = 'hour'
    } else if (kind !== 'stat' && kind !== 'gauge') {
      panel.query.dimensions = [{ column: id('Channel'), kind: 'category' }]
      if (kind === 'tree' || kind === 'treemap') panel.query.dimensions.unshift({ column: id('Country'), kind: 'category' })
      if (kind === 'parallel' || kind === 'radar') {
        panel.query.measures = [{ op: 'count_rows' }, { op: 'sum', column: id('Sales') }]
        if (kind === 'radar') panel.query.measures.push({ op: 'max', column: id('Sales') })
      }
    }
    return panel
  })
  const range = { kind: 'custom', start: '2026-06-01T10:00:00Z', end: '2026-06-01T12:00:00Z' }
  const definitionJson = JSON.stringify({ version: 2, default_range: range, time_zone: 'UTC', panels })
  const { dashboard } = await api.saveDashboard({ name: 'Channels', definitionJson }, auth)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.goto(`/dashboards/${dashboard?.id}`)
  await page.addStyleTag({ content: ':root { --primary: #3651a5; --ring: #6543ad; }' })
  const queries: string[] = []
  page.on('request', (req) => { if (req.url().endsWith('/QueryPanel')) queries.push(req.url()) })
  for (const panel of panels) {
    const article = page.getByRole('article').filter({ has: page.getByRole('heading', { name: panel.title, exact: true }) })
    const kind = panel.chart.kind
    if (kind !== 'table' && kind !== 'stat') {
      await expect(article.locator('[role="img"] svg path').first()).toBeAttached()
      await expect(article.locator('[role="img"] svg')).not.toContainText('undefined')
      if (process.env.GUIDE_SCREENSHOTS === '1') await article.screenshot({ path: testInfo.outputPath(`${kind}.png`) })
    }
    await article.getByRole('button', { name: 'View data', exact: true }).click()
    const dialog = page.getByRole('dialog')
    const table = kind === 'table'
    if (table) {
      await dialog.getByText('Next', { exact: true }).click()
      await expect(dialog.getByRole('button', { name: 'JSON' })).toBeEnabled()
      await expect(dialog.getByText(/Export current page \(2\)/)).toBeVisible()
      await dialog.getByRole('button', { name: 'Sales' }).click()
    }
    const count = kind === 'gauge' || kind === 'stat' ? 1 : kind === 'tree' || kind === 'treemap' ? 4 : 2
    const before = queries.length
    const displayed = await dialog.locator('tbody tr td').allTextContents()
    if (table) expect(displayed.map((s) => s.trim())).toEqual(['9007199254740993', '9007199254740992'])
    for (const format of ['JSON', 'CSV']) {
      const pending = page.waitForEvent('download')
      await dialog.getByRole('button', { name: format, exact: true }).click()
      const file = await pending
      const text = await readFile(await file.path(), 'utf8')
      if (format === 'JSON') {
        const data: unknown = JSON.parse(text)
        expect(data).toMatchObject({ rows: expect.any(Array), page: table ? 1 : 0 })
        if (!data || typeof data !== 'object' || !('rows' in data)) throw new Error('Missing export rows')
        expect(data.rows).toHaveLength(count)
        if (table) expect(data.rows).toEqual(displayed.map((s) => [s.trim()]))
      } else {
        expect(text.split('\r\n')).toHaveLength(count + 1)
        if (table) expect(text.split('\r\n').slice(1)).toEqual(displayed.map((s) => s.trim()))
      }
    }
    if (table) expect(queries).toHaveLength(before)
    await page.keyboard.press('Escape')
    await expect(dialog).not.toBeAttached()
  }
  expect(errors).toEqual([])
})

test('expanded time chart selects each Berlin 02:00 independently on a long axis', async ({ page, baseURL, browser }) => {
  const { tableId, id, auth } = await tableFixture(page, baseURL, 'Autumn sales',
    [['Placed', Kind.TIMESTAMP]], ['00:20', '01:10', '01:40'].map((time) => ({ Placed: `2026-10-25T${time}:00Z` })))
  await expect(page.getByRole('heading', { name: 'Autumn sales' })).toBeVisible()
  const api = createClient(DashboardService, createTestTransport(baseURL ?? ''))
  const line = panelStarter('line')
  const stat = panelStarter('stat')
  const panels = [line, stat]
  for (const p of panels) {
    p.source = { kind: 'internal_table', table_id: tableId }
    p.query.time_column = id('Placed')
  }
  line.query.dimensions = [{ kind: 'time_bucket', column: id('Placed') }]
  line.query.bucket = 'hour'
  const range = { kind: 'custom', start: '2026-10-24T00:00:00Z', end: '2026-10-27T00:00:00Z' }
  const definitionJson = JSON.stringify({ version: 2, default_range: range, time_zone: 'Europe/Berlin', panels })
  const { dashboard } = await api.saveDashboard({ name: 'Daylight saving', definitionJson }, auth)
  await page.goto(`/dashboards/${dashboard?.id}?refresh=60`)
  for (const index of [24, 25]) {
    await expect(page.locator('dd')).toHaveText('3')
    await page.getByRole('article').filter({ hasText: line.title }).getByLabel('Expand panel').click()
    const dialog = page.getByRole('dialog')
    await dialog.getByText('Select time range').click()
    const first = dialog.getByLabel('First bucket')
    await expect(first.locator('option').nth(24)).toContainText('02:00:00 GMT+2')
    await expect(first.locator('option').nth(25)).toContainText('02:00:00 GMT+1')
    await first.selectOption(String(index))
    await dialog.getByText('Apply to dashboard').click()
    const count = String(index - 23)
    await expect(page.locator('dd')).toHaveText(count)
    const url = new URL(page.url())
    expect(url.searchParams.get('start')).toBe(`2026-10-25T0${index - 24}:00:00Z`)
    expect(url.searchParams.get('refresh')).toBe('60')
    const other = await browser.newContext({ timezoneId: 'America/New_York', storageState: await page.context().storageState() })
    try {
      const reopened = await other.newPage()
      await reopened.goto(url.href)
      await expect(reopened.locator('dd')).toHaveText(count)
    } finally {
      await other.close()
    }
    await page.goBack()
  }
  await page.goto(`/dashboards/${dashboard?.id}?range=custom&start=2026-03-29T00:00:00Z&end=2026-03-29T03:00:00Z`)
  await page.getByText('Select time range').click()
  const first = page.getByLabel('First bucket')
  await expect(first.locator('option')).toHaveCount(3)
  await expect(first.locator('option').first()).toContainText('01:00:00 GMT+1')
  await expect(first.locator('option').nth(1)).toContainText('03:00:00 GMT+2')
  await page.getByText('Apply to dashboard').click()
  await expect(page).toHaveURL(/end=2026-03-29T01:00:00Z/)
})

test('validate previews and upgrade an existing dashboard on the first gauge save', async ({ page, baseURL, request }) => {
  const { tableId, id, auth } = await tableFixture(page, baseURL, 'Dispatches',
    [['Status', Kind.TEXT]], [{ Status: 'New' }, { Status: 'Sent' }])
  await expect(page.getByRole('heading', { name: 'Dispatches' })).toBeVisible()
  const transport = createTestTransport(baseURL ?? '')
  const api = createClient(DashboardService, transport)
  const accounts = createClient(AuthService, transport)
  const panel = panelStarter('table')
  panel.source = { kind: 'internal_table', table_id: tableId }
  panel.query.measures = [{ op: 'count_rows' }]
  const definitionJson = JSON.stringify({ version: 1, panels: [panel] })
  const { dashboard } = await api.saveDashboard({ name: 'Dispatches', definitionJson }, auth)
  if (!dashboard) throw new Error('Dashboard missing')
  const original = await api.duplicateDashboard({ sourceId: dashboard.id, name: 'Original dispatches' }, auth)
  expect(JSON.parse(original.dashboard?.definitionJson ?? '')).toMatchObject({
    version: 1, panels: [{ chart: { kind: 'table' }, id: expect.not.stringMatching(panel.id) }],
  })
  const grant = await accounts.issueApiToken({ name: 'Dashboard editor', scopes: ['dashboards:write', 'tables:read'] }, auth)
  const headers = { Authorization: `Bearer ${grant.token}` }
  try {
    for (const kind of ['stat', 'area', 'gauge', 'funnel', 'tree', 'treemap', 'parallel', 'radar'] as const) {
      const invalid = panelStarter(kind)
      invalid.source = panel.source
      invalid.query.dimensions = [{ column: id('Status'), kind: 'category' }]
      invalid.query.measures = [{ op: 'count_rows' }, { op: 'count_rows' }]
      if (kind === 'parallel') invalid.query.measures.pop()
      await expect(api.previewPanel({ panelJson: JSON.stringify(invalid) }, { headers })).rejects.toThrow(/invalid_argument/)
      const response = await request.post('/mcp', {
        headers: { ...headers, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
        data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: {
          name: 'preview_dashboard_panel', arguments: { panel: invalid },
        } },
      })
      expect(await response.json()).toMatchObject({ result: { isError: true } })
    }
  } finally {
    await accounts.revokeApiToken({ id: grant.metadata?.id }, auth)
  }
  await page.goto(`/dashboards/${dashboard.id}?edit=1`)
  await page.getByLabel('Edit panel', { exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('button', { name: 'Gauge', exact: true }).click()
  await dialog.getByLabel('Maximum', { exact: true }).fill('5')
  await expect(dialog.locator('[role="img"] svg')).toBeVisible()
  await dialog.getByRole('button', { name: 'Apply panel' }).click()
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByLabel('Expand panel')).toBeVisible()
  const saved = await api.getDashboard({ id: dashboard.id }, auth)
  expect(JSON.parse(saved.dashboard?.definitionJson ?? '')).toMatchObject({
    version: 2, panels: [{ chart: { kind: 'gauge', min: 0, max: 5 } }],
  })
  const upgraded = await api.duplicateDashboard({ sourceId: dashboard.id, name: 'Gauge copy' }, auth)
  expect(JSON.parse(upgraded.dashboard?.definitionJson ?? '')).toMatchObject({
    version: 2, panels: [{ chart: { kind: 'gauge', min: 0, max: 5 }, id: expect.not.stringMatching(panel.id) }],
  })
  await expect(api.saveDashboard({
    id: dashboard.id, expectedRevision: saved.dashboard?.revision, name: dashboard.name, definitionJson,
  }, auth)).rejects.toThrow(/cannot downgrade dashboard version/)
})

test('choose a table by folder, group orders by hour of day and exclude a channel', async ({ page, baseURL, request }) => {
  const { api: tables, tableId, id, auth } = await tableFixture(page, baseURL, 'Kiosk sales',
    [['Placed', Kind.TIMESTAMP], ['Channel', Kind.TEXT]],
    [['2026-06-01T09:15', 'Web'], ['2026-06-01T14:30', 'Store'], ['2026-06-02T14:45', null]].map(([Placed, Channel]) => (
      { Placed: `${Placed}:00Z`, ...Channel ? { Channel } : {} })))
  await expect(page.getByRole('heading', { name: 'Kiosk sales' })).toBeVisible()
  const folder = async (name: string, parentId = '') =>
    (await tables.saveTableFolder({ name, parentId }, auth)).folder?.id ?? ''
  const europe = await folder('Europe', await folder('Kiosks'))
  const americas = await folder('Kiosk archive')
  await tables.moveTable({ tableId, folderId: europe }, auth)
  // Table names are unique per folder, so both copies can share a name.
  for (const folderId of [americas, undefined]) {
    await tables.editTable({ change: { case: 'createTable', value: { name: 'Kiosk sales', folderId } } }, auth)
  }
  const api = createClient(DashboardService, createTestTransport(baseURL ?? ''))
  const range = { kind: 'custom', start: '2026-06-01T00:00:00Z', end: '2026-06-08T00:00:00Z' }
  const { dashboard } = await api.saveDashboard({
    name: 'Order times', definitionJson: JSON.stringify({ version: 1, default_range: range, time_zone: 'UTC', panels: [] }),
  }, auth)
  if (!dashboard) throw new Error('Dashboard missing')
  await page.goto(`/dashboards/${dashboard.id}?edit=1`)
  await page.getByRole('button', { name: 'Bar chart' }).first().click()
  const dialog = page.getByRole('dialog', { name: 'Edit panel' })
  await expect(dialog.getByText('Select a table to preview.')).toBeVisible()
  const picker = dialog.getByRole('combobox', { name: 'Table', exact: true })
  const search = page.getByRole('combobox', { name: 'Search Table' })
  for (const path of ['Kiosk archive', 'Unfiled', 'Kiosks › Europe']) {
    // Open, search and choose with the keyboard only.
    await picker.focus()
    await page.keyboard.press('Enter')
    await expect(search).toBeFocused()
    // Opening resets the search text, which can race with an instant fill.
    await expect(async () => {
      await search.fill(`kiosk sales ${path}`)
      await expect(page.getByRole('option')).toHaveCount(1, { timeout: 500 })
    }).toPass()
    await page.keyboard.press('ArrowDown')
    await page.keyboard.press('Enter')
    await expect(picker).toContainText(path)
  }
  await dialog.getByRole('combobox', { name: 'Group by' }).waitFor()
  await dialog.getByText('Select column').first().click()
  await page.getByRole('option', { name: /^Placed/ }).click()
  await dialog.getByRole('button', { name: 'Hour of day' }).click()
  await dialog.getByLabel('Group name').fill('Hour')
  await expect(dialog.locator('[role="img"] svg')).toBeVisible()
  await expect(dialog.getByLabel('Group expression')).toContainText('formatDate("%H")')
  if (process.env.GUIDE_SCREENSHOTS === '1') {
    await dialog.getByLabel('Group name').locator('xpath=ancestor::section[1]')
      .screenshot({ path: resolve(import.meta.dirname, '../public/help-screenshots/dashboard-expression.png') })
  }
  await picker.click()
  await page.getByRole('option').filter({ hasText: 'Kiosk archive' }).click()
  await page.getByRole('button', { name: 'Cancel', exact: true }).last().click()
  await expect(picker).toContainText('Kiosks › Europe')
  await dialog.getByRole('button', { name: 'Apply panel' }).click()
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByLabel('Expand panel')).toBeVisible()
  await page.getByRole('button', { name: 'View data', exact: true }).click()
  const data = page.getByRole('dialog')
  await expect(data.locator('tbody tr')).toHaveCount(24)
  await expect(data.locator('tbody tr').nth(9)).toContainText(/09\s*1/)
  await expect(data.locator('tbody tr').nth(14)).toContainText(/14\s*2/)
  await page.keyboard.press('Escape')

  const saved = await api.getDashboard({ id: dashboard.id }, auth)
  const definition = JSON.parse(saved.dashboard?.definitionJson ?? '')
  expect(definition).toMatchObject({ version: 3, panels: [{
    source: { table_id: tableId },
    query: { dimensions: [{ kind: 'expression', columns: { Placed: id('Placed') }, label: 'Hour' }] },
  }] })
  const [panel] = definition.panels

  // Negated filters keep the order without a channel.
  for (const [operator, value, count] of [['equal', 'Web', 1], ['not_equal', 'Web', 2], ['not_contains', 'to', 2]]) {
    const filtered = { ...panelStarter('stat'), source: panel.source }
    filtered.query.filters = { combinator: 'and', children: [{ column: id('Channel'), operator, value }] } as never
    const { outcome } = await api.previewPanel({ panelJson: JSON.stringify(filtered) }, auth)
    expect(JSON.parse(outcome?.resultJson ?? ''), String(operator)).toMatchObject({ rows: [[String(count)]] })
  }

  const accounts = createClient(AuthService, createTestTransport(baseURL ?? ''))
  const grant = await accounts.issueApiToken({ name: 'Expressions', scopes: ['dashboards:write', 'tables:read'] }, auth)
  const headers = { Authorization: `Bearer ${grant.token}` }
  try {
    for (const body of ['$run.id + $json.Channel', '$json.Channel + uuid()', '$json.Channel + randomInt(1, 9)',
      '$vars.secret + $json.Channel', '$input[0].Channel', '$json.Channel.replace("a", "b")',
      `$json.Channel + "${'x'.repeat(1100)}"`, `${'('.repeat(80)}$json.Channel${')'.repeat(80)} + "x"`]) {
      const hostile = structuredClone(panel)
      hostile.query.dimensions = [{ kind: 'expression', expression: `{{ ${body} }}`, columns: { Channel: id('Channel') } }]
      await expect(api.previewPanel({ panelJson: JSON.stringify(hostile) }, { headers }), body).rejects.toThrow(/invalid_argument/)
      const response = await request.post('/mcp', {
        headers: { ...headers, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
        data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'preview_dashboard_panel', arguments: { panel: hostile } } },
      })
      expect(await response.json(), body).toMatchObject({ result: { isError: true } })
    }
  } finally {
    await accounts.revokeApiToken({ id: grant.metadata?.id }, auth)
  }

  // Renaming the column keeps the panel and updates the expression in the editor.
  const { schema } = await tables.getTable({ tableId }, auth)
  await tables.editTable({ tableId, revision: schema?.table?.revision,
    change: { case: 'renameColumn', value: { id: id('Placed'), name: 'Ordered at' } } }, auth)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(`/dashboards/${dashboard.id}?edit=1`)
  await expect(page.getByRole('article').locator('[role="img"] svg')).toBeVisible()
  await page.getByLabel('Edit panel', { exact: true }).click()
  await expect(dialog.getByLabel('Group expression')).toContainText('$json["Ordered at"].formatDate("%H")')
  await expect(dialog.locator('[role="img"] svg')).toBeVisible()
})

test.describe('database panel permissions', () => {
  const slug = 'dashboard-readers'
  releaseTestTenants(slug)
  test('saved results are shared with operators, previews only with authors, both within one tenant', async ({ request, baseURL }) => {
    const { E2E_POSTGRES, E2E_DATABASE_URL } = process.env
    if (!E2E_POSTGRES || !E2E_DATABASE_URL || !baseURL) throw Error('Missing isolated smoke stack')
    const transport = createTestTransport(baseURL)
    const api = createClient(DashboardService, transport)
    const accounts = createClient(AuthService, transport)
    const team = createClient(TeamService, transport)
    const password = 'browser-smoke-password'
    const { token, user } = await accounts.login({ email: 'smoke@example.test', password })
    if (!user) throw Error('Missing owner')
    const auth = { headers: { Authorization: `Bearer ${token}` } }
    const { tenantId } = await team.createTenant({ name: 'Dashboard readers', slug }, auth)
    await team.switchTenant({ tenantId }, auth)
    execFileSync('docker', ['exec', E2E_POSTGRES, 'psql', '-U', 'wormation', '-c',
      'CREATE TABLE dashboard_orders AS SELECT generate_series(1, 58) AS customer'])
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: 'Orders', type: 'postgres', fields: {
        host: '127.0.0.1', port: new URL(E2E_DATABASE_URL).port, username: 'wormation',
        password: 'wormation', database: 'wormation', tls: 'disable',
      },
    }, auth)
    if (!credential) throw Error('Missing credential')
    const stat = panelStarter('stat')
    stat.source = { kind: 'database', credential_id: credential.id, schema: 'public', table: 'dashboard_orders' }
    const range = { kind: 'custom', start: '2026-06-01T10:00:00Z', end: '2026-06-01T12:00:00Z' }
    const { dashboard } = await api.saveDashboard({
      name: 'Orders', definitionJson: JSON.stringify({ version: 2, default_range: range, panels: [stat] }),
    }, auth)
    if (!dashboard) throw Error('Missing dashboard')
    const saved = await api.queryPanel({ dashboardId: dashboard.id, panelId: stat.id }, auth)
    const radar = panelStarter('radar')
    radar.source = stat.source
    radar.query.dimensions = [{ column: 'customer', kind: 'category' }]
    radar.query.measures = [{ op: 'count_rows' }, { op: 'sum', column: 'customer' }, { op: 'max', column: 'customer' }]
    const preview = await api.previewPanel({ panelJson: JSON.stringify(radar) }, auth)
    const savedId = saved.outcome?.queryId
    const previewId = preview.outcome?.queryId
    if (!savedId || !previewId) throw Error('Expected two database jobs')
    const jobs: string[] = [savedId, previewId]
    for (const queryId of jobs) {
      await expect.poll(async () => {
        const { outcome } = await api.getDashboardQueryResult({ queryId }, auth)
        if (outcome?.status === PanelQueryStatus.FAILED) throw Error(outcome.errorMessage)
        return outcome?.status
      }, { timeout: 15000 }).toBe(PanelQueryStatus.READY)
    }
    const mcp = async (token: string, queryId: string) => {
      const response = await request.post('/mcp', {
        headers: { Authorization: `Bearer ${token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
        data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: {
          name: 'get_dashboard_query_result', arguments: { query_id: queryId },
        } },
      })
      return response.json()
    }
    for (const role of ['viewer', 'operator', 'editor']) {
      const email = `dashboard-${role}@example.test`
      const invitation = await team.invite({ email, role }, auth)
      await team.redeemInvitation({ token: invitation.token, displayName: role, password })
      const session = await accounts.login({ email, password })
      const caller = { headers: { Authorization: `Bearer ${session.token}` } }
      const scopes = ['dashboards:read']
      if (role !== 'viewer') scopes.push('runs:read')
      if (role === 'editor') scopes.push('dashboards:write', 'credentials:read')
      const grant = await accounts.issueApiToken({ name: 'Read results', scopes }, caller)
      const options = { headers: { Authorization: `Bearer ${grant.token}` } }
      try {
        const read = await api.getDashboard({ id: dashboard.id }, options)
        expect(read.dashboard?.databasePanelsRedacted).toBe(role === 'viewer')
        const shared = await api.queryPanel({ dashboardId: dashboard.id, panelId: stat.id }, options)
        if (role === 'viewer') expect(shared.outcome?.errorKind).toBe('missing_permission')
        else expect(shared.outcome?.queryId).toBe(savedId)
        for (const queryId of jobs) {
          const { outcome } = await api.getDashboardQueryResult({ queryId }, options)
          const reply = await mcp(grant.token, queryId)
          if (role === 'viewer' || (queryId === previewId && role !== 'editor')) {
            expect(outcome).toMatchObject({ errorKind: 'missing_permission', resultJson: '' })
            expect(reply).toMatchObject({ result: { structuredContent: { status: 'failed', error_kind: 'missing_permission' } } })
          } else {
            const result = queryId === savedId ? { rows: [['58']] } : { truncated: true, total_rows: 58, notice: 'Showing 10 of 58 groups.' }
            expect(JSON.parse(outcome?.resultJson ?? '')).toMatchObject(result)
            expect(reply).toMatchObject({ result: { structuredContent: { status: 'ready', result } } })
          }
        }
      } finally {
        await accounts.revokeApiToken({ id: grant.metadata?.id }, caller)
      }
      if (role === 'editor') {
        for (const missing of ['dashboards:write', 'credentials:read']) {
          const limited = await accounts.issueApiToken({
            name: `Without ${missing}`, scopes: scopes.filter((scope) => scope !== missing),
          }, caller)
          try {
            const headers = { Authorization: `Bearer ${limited.token}` }
            const { outcome } = await api.getDashboardQueryResult({ queryId: previewId }, { headers })
            expect(outcome).toMatchObject({ errorKind: 'missing_permission', resultJson: '' })
            expect(await mcp(limited.token, previewId)).toMatchObject({
              result: { structuredContent: { status: 'failed', error_kind: 'missing_permission' } },
            })
            await expect(api.previewPanel({ panelJson: JSON.stringify(radar) }, { headers })).rejects.toThrow(/permission_denied/)
          } finally {
            await accounts.revokeApiToken({ id: limited.metadata?.id }, caller)
          }
        }
      }
    }
    await team.switchTenant({ tenantId: user.tenantId }, auth)
    const foreign = await accounts.issueApiToken({ name: 'Other tenant', scopes: ['dashboards:read', 'runs:read'] }, auth)
    try {
      await expect(api.getDashboardQueryResult({ queryId: savedId }, auth)).rejects.toThrow(/not_found/)
      expect(await mcp(foreign.token, savedId)).toMatchObject({ result: { isError: true } })
    } finally {
      await accounts.revokeApiToken({ id: foreign.metadata?.id }, auth)
    }
  })
})
