import { execFileSync } from 'node:child_process'
import { readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { fromBinary } from '@bufbuild/protobuf'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DashboardService, PanelQueryStatus, QueryPanelRequestSchema } from '../src/gen/wormation/v1/dashboard_pb'
import { InternalColumnKind as Kind } from '../src/gen/wormation/v1/table_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { panelStarter, richTextPanel } from '../src/lib/dashboards'
import { tableFixture } from './tables'
import { releaseTestTenants } from './tenant-fixture'
import { createTestTransport } from './transport'

test.use({ trace: 'off' })
test('create, arrange and read Rich Text without a source or a query', async ({ page, baseURL, request }) => {
  const transport = createTestTransport(baseURL ?? '')
  const api = createClient(DashboardService, transport)
  const accounts = createClient(AuthService, transport)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await accounts.login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const { dashboard } = await api.saveDashboard({ name: 'Order handbook', definitionJson: '{"version":1,"panels":[]}' }, auth)
  if (!dashboard) throw Error('Missing dashboard')
  const calls: string[] = []
  page.on('request', req => {
    if (/DashboardService\/(QueryPanel|PreviewPanel|GetDashboardQueryResult)|tracking\.invalid/.test(req.url())) calls.push(req.url())
  })
  await page.goto('/dashboards')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByText('Order handbook', { exact: true })).toBeVisible()
  await page.goto(`/dashboards/${dashboard.id}?refresh=30`)
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const dialog = page.getByRole('dialog', { name: 'Edit Rich Text' })
  await page.getByRole('button', { name: /Rich Text/ }).click()
  await expect(dialog.getByText('Apply', { exact: true })).toBeDisabled()
  await dialog.getByLabel('Title', { exact: true }).fill('Reading order counts')
  const visual = dialog.getByLabel('Panel rich text')
  await visual.focus()
  await visual.evaluate(el => {
    const clipboardData = new DataTransfer()
    clipboardData.setData('text/html', 'Only <b>paid</b> <a href="javascript:alert(1)">orders</a> count.<img src="https://tracking.invalid/paste"><script>alert(1)</script>')
    el.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }))
  })
  await expect(dialog.locator('section strong')).toHaveText('paid')
  await expect(dialog.locator('img, script, a')).toHaveCount(0)
  await dialog.getByText('Markdown', { exact: true }).click()
  const source = dialog.getByLabel('Panel Markdown')
  await expect(source).toHaveValue('Only **paid** orders count.')
  await source.fill('é'.repeat(16_384) + '!')
  await expect(dialog.getByRole('status')).toContainText('Change exceeds 32 KiB')
  await expect(source).toHaveValue('Only **paid** orders count.')
  await source.fill('<script>alert(1)</script>\n\n![pixel](https://tracking.invalid/image)\n\n[bad](javascript:alert)')
  await expect(dialog.locator('section')).toContainText('<script>alert(1)</script>')
  await expect(dialog.locator('section img, section a, section script')).toHaveCount(0)
  if (process.env.GUIDE_SCREENSHOTS === '1' && (!process.env.GUIDE_SCREENSHOT || process.env.GUIDE_SCREENSHOT === 'dashboard-rich-text.png')) {
    const intro = 'Only **paid** orders count. Today’s total can lag by 15 minutes.\n\n- Check the time range above the chart.\n- If orders are missing, [open the runbook](https://example.org/orders).'
    await source.fill(intro)
    await expect(dialog.locator('section strong')).toHaveText('paid')
    await dialog.screenshot({ path: resolve(import.meta.dirname, '../public/help-screenshots/dashboard-rich-text.png') })
  }
  const markdown = 'Only **paid** orders count.\n\n[Runbook](https://example.org/orders)\n\n- [x] Reviewed\n\n' + 'Long instructions. '.repeat(130)
  await source.fill(markdown)
  await dialog.getByText('Rich text', { exact: true }).click()
  await expect(dialog.locator('section strong')).toHaveText('paid')
  await dialog.getByText('Apply', { exact: true }).click()
  const article = page.getByRole('article')
  await expect(article.locator('strong')).toHaveText('paid')
  await button('Duplicate panel').click()
  await article.last().getByRole('button', { name: 'Move panel earlier' }).click()
  await expect(article.first().getByRole('heading')).toHaveText('Reading order counts (copy)')
  await article.first().getByRole('button', { name: 'Remove panel' }).click()
  await article.getByRole('button', { name: '6', exact: true }).click()
  await button('Edit panel').click()
  await dialog.getByLabel('Title', { exact: true }).fill('Discard this')
  await dialog.getByText('Cancel', { exact: true }).click()
  await button('Add panel').click()
  await page.getByRole('dialog', { name: 'Add panel' }).getByRole('button', { name: /Rich Text/ }).click()
  await dialog.getByText('Cancel', { exact: true }).click()
  await button('Save').click()
  await expect(button('Expand panel')).toBeVisible()
  await page.reload()
  const link = article.getByRole('link', { name: 'Runbook' })
  await expect(link).toHaveAttribute('rel', 'noopener noreferrer')
  const region = article.getByRole('region')
  expect(await region.evaluate(el => el.scrollHeight > el.clientHeight && el.scrollWidth <= el.clientWidth)).toBe(true)
  await region.focus()
  await page.keyboard.press('Tab')
  await expect(link).toBeFocused()
  const color = () => link.evaluate(el => getComputedStyle(el).color)
  const light = await color()
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect.poll(color).not.toBe(light)
  await page.addStyleTag({ content: ":root[data-scheme='custom-e2e'] { --foreground: rgb(244, 241, 238); }" })
  await page.evaluate(() => { document.documentElement.dataset.scheme = 'custom-e2e' })
  await expect(link).toHaveCSS('color', 'rgb(244, 241, 238)')
  await expect(button('View data')).toHaveCount(0)
  await expect(button('Refresh')).toHaveCount(0)
  await button('Expand panel').click()
  await expect(page.getByRole('dialog').getByRole('checkbox')).toBeDisabled()
  await page.keyboard.press('Escape')
  const saved = await api.getDashboard({ id: dashboard.id }, auth)
  const panel = { ...richTextPanel(), title: 'Reading order counts', text: markdown, width: 6 }
  const definition: unknown = JSON.parse(saved.dashboard?.definitionJson ?? '')
  expect(definition).toMatchObject({ version: 4, panels: [{ ...panel, id: expect.any(String) }] })
  for (const text of [' \n ', 'é'.repeat(16_384) + '!']) {
    await expect(api.saveDashboard({
      id: dashboard.id, expectedRevision: saved.dashboard?.revision, name: dashboard.name,
      definitionJson: JSON.stringify({ version: 4, panels: [{ ...panel, text }] }),
    }, auth)).rejects.toThrow(/invalid_argument.*nonblank text/)
  }
  expect((await api.getDashboard({ id: dashboard.id }, auth)).dashboard).toEqual(saved.dashboard)

  // A concurrent MCP edit must preserve the browser draft and remain inert on reload.
  await button('Edit').click()
  await button('Duplicate panel').click()
  const grant = await accounts.issueApiToken({ name: 'Text editor', scopes: ['dashboards:write', 'dashboards:read'] }, auth)
  const headers = { Authorization: `Bearer ${grant.token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' }
  const mcp = async (name: string, args: object): Promise<unknown> => {
    const reply = await request.post('/mcp', {
      headers, data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } },
    })
    return reply.json()
  }
  try {
    panel.text = '<img src="https://tracking.invalid/pixel">\n\n![pixel](https://tracking.invalid/image)\n\n[bad](javascript:alert)\n\n{{ $json.secret }}'
    const update = { id: dashboard.id, expected_revision: saved.dashboard?.revision, name: dashboard.name, definition: { version: 4, panels: [panel] } }
    const result = { result: { structuredContent: { dashboard: { definition: update.definition } } } }
    expect(await mcp('save_dashboard', update)).toMatchObject(result)
    expect(await mcp('get_dashboard', { id: dashboard.id })).toMatchObject(result)
    const error = /invalid_argument.*Rich Text panels have no data query/
    await expect(api.previewPanel({ panelJson: JSON.stringify(panel) }, auth)).rejects.toThrow(error)
    await expect(api.queryPanel({ dashboardId: dashboard.id, panelId: panel.id }, auth)).rejects.toThrow(error)
    const mcpError = { result: { isError: true, content: [{ text: expect.stringContaining('Rich Text panels have no data query.') }] } }
    expect(await mcp('preview_dashboard_panel', { panel })).toMatchObject(mcpError)
    expect(await mcp('query_dashboard_panel', { dashboard_id: dashboard.id, panel_id: panel.id })).toMatchObject(mcpError)
    const postgres = process.env.E2E_POSTGRES
    if (!postgres) throw Error('Missing isolated smoke stack')
    const jobs = execFileSync('docker', ['exec', postgres, 'psql', '-U', 'wormation', '-Atc',
      `SELECT count(*) FROM dashboard_queries WHERE panel_id = '${panel.id}'`], { encoding: 'utf8' })
    expect(jobs.trim()).toBe('0')
    await button('Save').click()
    await expect(page.getByRole('dialog', { name: 'Dashboard changed' })).toBeVisible()
    await expect(page.locator('article')).toHaveCount(2)
    await button('Reload latest').click()
    await expect(article).toContainText('{{ $json.secret }}')
    await expect(article.locator('img, a, script')).toHaveCount(0)
    await button('Edit panel').click()
    await expect(dialog.locator('section')).toContainText('{{ $json.secret }}')
    await expect(dialog.locator('section a, img, script')).toHaveCount(0)
    // Tiptap retains link marks for editing but strips disallowed destinations.
    await expect(dialog.getByRole('link', { name: 'bad' })).toHaveAttribute('href', '')
    await dialog.getByText('Cancel', { exact: true }).click()
    await button('Cancel').click()
    await button('Expand panel').click()
    await expect(page.getByRole('dialog')).toContainText('{{ $json.secret }}')
    await expect(page.getByRole('dialog').locator('img, a, script')).toHaveCount(0)
    await page.keyboard.press('Escape')
    await button('Edit').click()
    await button('Duplicate panel').click()
    const latest = (await api.getDashboard({ id: dashboard.id }, auth)).dashboard
    expect(await mcp('save_dashboard', { ...update, expected_revision: latest?.revision })).toMatchObject(result)
    await button('Save').click()
    await button('Save as copy').click()
    await expect(page.getByRole('heading', { name: 'Order handbook (copy)' })).toBeVisible()
    await expect(article).toHaveCount(2)
    const copy = await api.getDashboard({ id: new URL(page.url()).pathname.split('/').at(-1) }, auth)
    expect(JSON.parse(copy.dashboard?.definitionJson ?? '')).toMatchObject({
      version: 4, panels: [panel.title, `${panel.title} (copy)`].map(title => ({
        title, text: panel.text, id: expect.not.stringMatching(panel.id),
      })),
    })
    expect(calls).toEqual([])
  } finally {
    await accounts.revokeApiToken({ id: grant.metadata?.id }, auth)
  }
})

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
  const instructions = { ...richTextPanel(), text: 'Select a spike to inspect the orders.' }
  const definitionJson = JSON.stringify({ version: 4, default_range: range, time_zone: 'UTC', panels: [...panels, instructions] })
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
  const queries: string[] = []
  page.on('request', req => {
    if (req.url().endsWith('DashboardService/QueryPanel')) {
      const body = req.postDataBuffer()?.subarray(5) ?? new Uint8Array()
      queries.push(fromBinary(QueryPanelRequestSchema, body).panelId)
    }
  })
  await page.goto(`/dashboards/${dashboard.id}`)
  const filtered = page.getByRole('article').filter({ hasText: stat.title })
  await expect(filtered.locator('dd')).toHaveText('4')
  const allIds = panels.map(p => p.id).sort()
  const filteredIds = panels.filter(p => p.query.time_column).map(p => p.id).sort()
  expect(queries.splice(0).sort()).toEqual(allIds)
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
  await expect(page.getByText(instructions.text)).toBeVisible()
  expect(queries.splice(0).sort()).toEqual(filteredIds)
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
  await expect(page.getByText(instructions.text)).toBeVisible()
  expect(queries.splice(0).sort()).toEqual(filteredIds)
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
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Edit', exact: true })).toBeVisible()
  await expect.poll(() => queries.slice().sort()).toEqual([...filteredIds, ...filteredIds, ...allIds].sort())
  await expect(page.getByText(instructions.text)).toBeVisible()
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
    const note = { ...richTextPanel(), text: 'Read this before using the chart.' }
    const { dashboard } = await api.saveDashboard({
      name: 'Orders', definitionJson: JSON.stringify({ version: 4, default_range: range, panels: [stat, note] }),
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
        expect(JSON.parse(read.dashboard?.definitionJson ?? '')).toMatchObject({ panels: [expect.anything(), note] })
        if (role === 'viewer') {
          await expect(api.saveDashboard({ name: 'Unauthorized', definitionJson: JSON.stringify({ version: 4, panels: [note] }) }, options)).rejects.toThrow(/permission_denied/)
        }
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
      await expect(api.getDashboard({ id: dashboard.id }, auth)).rejects.toThrow(/not_found/)
      await expect(api.getDashboardQueryResult({ queryId: savedId }, auth)).rejects.toThrow(/not_found/)
      expect(await mcp(foreign.token, savedId)).toMatchObject({ result: { isError: true } })
    } finally {
      await accounts.revokeApiToken({ id: foreign.metadata?.id }, auth)
    }
  })
})
