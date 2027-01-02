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
import { SharedKvService } from '../src/gen/wormation/v1/kv_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { panelStarter, richTextPanel } from '../src/lib/dashboards'
import { tableFixture } from './tables'
import { releaseTestTenants } from './tenant-fixture'
import { createTestTransport } from './transport'

test.use({ trace: 'off' })
test('KV dashboard shows a projected reading and refreshes the saved key', async ({ page, baseURL }) => {
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const kv = createClient(SharedKvService, transport)
  const api = createClient(DashboardService, transport)
  const key = `dashboard.${crypto.randomUUID()}`
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: 'Report ERP sync', nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'write', type: 'core.kvStore', behaviorVersion: 1, x: 300, configJson: JSON.stringify({
        operation: 'set', key, valueType: 'object', value: '{{ $json }}',
      }) },
    ], edges: [{ from: 'start', to: 'write' }],
  } }, auth)
  if (!flow) throw Error('Missing workflow')
  const runs = createClient(RunService, transport)
  async function write(processed: number) {
    const { runId } = await runs.startRun({ flowId: flow?.id, draft: flow, inputJson: JSON.stringify({ processed, sibling: 'private' }) }, auth)
    await expect.poll(async () => (await runs.getRun({ runId }, auth)).state?.run?.status).toBe('succeeded')
  }
  await write(1482)
  const { dashboard } = await api.saveDashboard({ name: 'ERP health', definitionJson: '{"version":1,"panels":[]}' }, auth)
  if (!dashboard) throw Error('Missing dashboard')
  await page.goto('/dashboards')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByText('ERP health', { exact: true })).toBeVisible()
  await page.goto(`/dashboards/${dashboard.id}`)
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  await page.getByRole('button', { name: /Single value/ }).click()
  const dialog = page.getByRole('dialog', { name: 'Edit panel' })
  await expect(dialog.getByRole('checkbox', { name: 'Hide panel header' })).toBeChecked()
  await dialog.getByRole('button', { name: 'KV Store' }).click()
  await dialog.getByPlaceholder('erp.sync').fill(key)
  await dialog.getByPlaceholder('processed or items[0].price').fill('processed')
  await expect(dialog.getByText('1482', { exact: true })).toBeVisible()
  await expect(dialog.getByText('Filters', { exact: true })).toHaveCount(0)
  await dialog.getByLabel('Single value formatting').press('Space')
  await dialog.getByRole('button', { name: 'Add base' }).click()
  await expect(dialog.getByText('Normal', { exact: true })).toBeVisible()
  await button('Apply panel').click()
  await button('Save').click()
  await expect(page.getByRole('article')).toContainText('1482')
  await expect(page.locator('article h2')).toHaveCount(0)
  const contrast = await page.getByRole('article').evaluate(article => {
    const ctx = document.createElement('canvas').getContext('2d')
    function luminance(color: string) {
      if (!ctx) throw Error('Missing canvas')
      ctx.fillStyle = color
      ctx.fillRect(0, 0, 1, 1)
      const [r, g, b] = ctx.getImageData(0, 0, 1, 1).data
      const linear = (v: number) => v <= 10 ? v / 3294.6 : ((v / 255 + 0.055) / 1.055) ** 2.4
      return linear(r) * 0.2126 + linear(g) * 0.7152 + linear(b) * 0.0722
    }
    return ['default-light', 'default-dark', 'custom'].flatMap(scheme => {
      article.dataset.scheme = scheme
      if (scheme === 'custom') {
        article.style.setProperty('--card', '#0b3440')
        article.style.setProperty('--card-foreground', '#e4fbff')
      }
      const bg = luminance(getComputedStyle(article).backgroundColor)
      const ratios = Array.from(article.querySelectorAll('dd'), item => {
        const fg = luminance(getComputedStyle(item).color)
        return (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05)
      })
      delete article.dataset.scheme
      article.style.removeProperty('--card')
      article.style.removeProperty('--card-foreground')
      return ratios
    })
  })
  expect(contrast).toHaveLength(6)
  expect(Math.min(...contrast)).toBeGreaterThanOrEqual(4.5)
  const saved = (await api.getDashboard({ id: dashboard.id }, auth)).dashboard
  expect(saved?.definitionJson).toContain('"version":5')
  expect(saved?.definitionJson).not.toContain('private')
  for (const kind of ['table', 'gauge']) {
    const { outcome } = await api.previewPanel({ panelJson: JSON.stringify({
      id: crypto.randomUUID(), title: 'ERP', source: { kind: 'kv_store', selections: [{ key, path: 'processed' }] },
      chart: { kind }, query: {},
    }) }, auth)
    expect(outcome?.status).toBe(PanelQueryStatus.READY)
    expect(outcome?.resultJson).toContain('1482')
    expect(outcome?.resultJson).not.toContain('private')
  }
  await write(0)
  await button('Refresh').click()
  await expect(page.locator('article dd').first()).toHaveText('0')
  await page.reload()
  await expect(page.getByRole('article')).toContainText('Normal')
  if (!saved) throw Error('Missing saved dashboard')
  await button('Edit').click()
  await page.getByLabel('Duplicate panel', { exact: true }).click()
  await api.saveDashboard({ id: saved.id, name: 'Concurrent edit', definitionJson: saved.definitionJson, expectedRevision: saved.revision }, auth)
  await button('Save').click()
  await expect(page.getByRole('dialog', { name: 'Dashboard changed' })).toBeVisible()
  await button('Save as copy').click()
  await expect(page.getByRole('heading', { name: 'ERP health (copy)' })).toBeVisible()
  await expect(page.getByRole('article').filter({ hasText: 'Normal' })).toHaveCount(2)
  await api.deleteDashboard({ id: new URL(page.url()).pathname.split('/').pop() }, auth)
  await api.deleteDashboard({ id: dashboard.id }, auth)
  const { metadata } = await kv.getKey({ key }, auth)
  await kv.deleteKey({ key, revision: metadata?.revision }, auth)
})

test('Single value reads every KV type and repairs an invalid property on a date', async ({ page, baseURL }) => {
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const kv = createClient(SharedKvService, transport)
  const api = createClient(DashboardService, transport)
  const prefix = `types.${crypto.randomUUID()}`
  const samples = [
    { type: 'date', value: '2028-02-29', label: '2028-02-29' },
    { type: 'datetime', value: '2028-02-29T23:59:59.123456', label: '2028-02-29T23:59:59.123456' },
    { type: 'text', value: '00123', label: '00123' },
    { type: 'number', value: 0, label: '0' },
    { type: 'boolean', value: false, label: 'false' },
    { type: 'null', value: null, label: 'No value' },
    { type: 'object', value: { field: '<b>test</b>' }, label: '{"field":"<b>test</b>"}' },
    { type: 'array', value: [1, false, null], label: '[1,false,null]' },
  ]
  const panels = []
  for (const { type, value } of samples) {
    const key = `${prefix}.${type}`
    await kv.setKey({ key, valueType: type, valueJson: JSON.stringify(value) }, auth)
    const selection = type === 'date' ? { key, path: 'old.field' } : { key }
    panels.push({
      id: crypto.randomUUID(), title: type, chart: { kind: 'stat' }, query: {},
      source: { kind: 'kv_store', selections: [selection] },
    })
  }
  const { dashboard } = await api.saveDashboard({
    name: 'All KV types', definitionJson: JSON.stringify({ version: 5, panels }),
  }, auth)
  if (!dashboard) throw Error('Missing dashboard')
  await page.goto(`/dashboards/${dashboard.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const date = page.getByRole('article').first()
  await expect(date).toContainText('Date has no properties')
  await expect(date).not.toContainText('2028-02-29')
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await date.getByLabel('Edit panel', { exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Edit panel' })
  await dialog.getByRole('button', { name: 'Use whole value' }).click()
  await expect(dialog.locator('dd')).toHaveText('2028-02-29')
  await expect(dialog.getByLabel('Property (optional)')).toHaveCount(0)
  await expect(dialog.getByLabel('Array length')).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Apply panel' }).click()
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(date.locator('dd')).toHaveText('2028-02-29')
  await page.reload()
  await expect(page.locator('article dd')).toHaveText(samples.map(sample => sample.label))
  await expect(page.locator('article dd b')).toHaveCount(0)
  await api.deleteDashboard({ id: dashboard.id }, auth)
  for (const { type } of samples) {
    const key = `${prefix}.${type}`
    const { metadata } = await kv.getKey({ key }, auth)
    await kv.deleteKey({ key, revision: metadata?.revision }, auth)
  }
})

test('a copied KV dashboard rechecks a renewed heartbeat and exports only the selected readings', async ({ page, baseURL }) => {
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const kv = createClient(SharedKvService, transport)
  const api = createClient(DashboardService, transport)
  const key = `sync.${crypto.randomUUID()}`
  const heartbeat = `${key}.heartbeat`
  const { revision } = await kv.setKey({ key, valueJson: '{"items":[120,"=SUM(A1)",null],"batch":{"ids":[9007199254740993]},"private":42}' }, auth)
  const selections = [{ key, path: 'items[0]' }, { key, path: 'items', length: true },
    { key, path: 'items[1]' }, { key, path: 'items[2]' }, { key, path: 'items[3]' },
    { key, path: 'batch' }, { key, path: 'batch.ids' }, { key, path: 'batch.ids[0]' }]
  const panels = [
    { title: 'Heartbeat', chart: { kind: 'stat' }, source: { kind: 'kv_store', selections: [{ key: heartbeat }] },
      display: { stat: { mappings: [{ value: true, show: { label: 'Healthy' } }], missing: { label: 'No heartbeat' } } } },
    { title: 'Progress', chart: { kind: 'gauge' }, source: { kind: 'kv_store', selections: selections.slice(0, 1) } },
    { title: 'Readings', chart: { kind: 'table' }, source: { kind: 'kv_store', selections } },
  ].map(panel => ({ ...panel, id: crypto.randomUUID(), query: {} }))
  const { dashboard } = await api.saveDashboard({ name: 'Current values', definitionJson: JSON.stringify({ version: 5, panels }) }, auth)
  if (!dashboard) throw Error('Missing dashboard')
  const { dashboard: copy } = await api.duplicateDashboard({ sourceId: dashboard.id, name: 'Live copy' }, auth)
  if (!copy) throw Error('Missing copy')
  await page.goto('/dashboards')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByText('Live copy', { exact: true })).toBeVisible()
  await page.goto(`/dashboards/${copy.id}`)
  const articles = page.getByRole('article')
  await expect(articles.first()).toContainText('No heartbeat')
  for (const article of await articles.all()) {
    await article.getByLabel('Expand panel').click()
    await expect(page.getByRole('dialog')).toBeVisible()
    await page.keyboard.press('Escape')
  }
  await articles.nth(1).getByRole('button', { name: 'View data', exact: true }).click()
  await expect(page.getByRole('dialog').getByRole('cell', { name: '120', exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await articles.last().getByRole('button', { name: 'View data', exact: true }).click()
  for (const format of ['JSON', 'CSV']) {
    const pending = page.waitForEvent('download')
    await page.getByRole('dialog').getByRole('button', { name: format }).click()
    const content = await readFile(await (await pending).path(), 'utf8')
    expect(content).not.toContain('private')
    expect(content.match(/9007199254740993/g)).toHaveLength(3)
    if (format === 'CSV') expect(content).toContain("'=SUM(A1)")
    else expect(JSON.parse(content)).toMatchObject({ rows: [
      [key, 'items[0]', 'number', '120', 'present', expect.any(String), null],
      [key, 'length(items)', 'number', '3', 'present', expect.any(String), null],
      [key, 'items[1]', 'string', '=SUM(A1)', 'present', expect.any(String), null],
      [key, 'items[2]', 'null', null, 'null', expect.any(String), null],
      [key, 'items[3]', '', null, 'property_missing', expect.any(String), null],
      [key, 'batch', 'object', '{"ids":[9007199254740993]}', 'present', expect.any(String), null],
      [key, 'batch.ids', 'array', '[9007199254740993]', 'present', expect.any(String), null],
      [key, 'batch.ids[0]', 'number', '9007199254740993', 'present', expect.any(String), null],
    ] })
  }
  await page.keyboard.press('Escape')
  const beat = { key: heartbeat, valueJson: 'true', ttlSeconds: 3 }
  const first = await kv.setKey(beat, auth)
  const refresh = page.getByRole('button', { name: 'Refresh', exact: true })
  await refresh.click()
  await expect(articles.first()).toContainText('Healthy')
  const renewed = page.waitForResponse(r => r.url().endsWith('/QueryKvPanels'))
  await kv.setKey({ ...beat, revision: first.revision, ttlSeconds: 6 }, auth)
  await renewed
  await expect(articles.first()).toContainText('Healthy')
  await expect(articles.first()).toContainText('No heartbeat', { timeout: 10000 })
  const again = await kv.setKey({ key: heartbeat, valueJson: 'true' }, auth)
  await refresh.click()
  await expect(articles.first()).toContainText('Healthy')
  await kv.deleteKey({ key: heartbeat, revision: again.revision }, auth)
  await refresh.click()
  await expect(articles.first()).toContainText('No heartbeat')
  await kv.deleteKey({ key, revision }, auth)
  await api.deleteDashboard({ id: copy.id }, auth)
  await api.deleteDashboard({ id: dashboard.id }, auth)
})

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
  stat.hide_header = false
  stat.title = 'Paid orders'
  area.title = 'Hourly revenue'
  table.title = 'Order times'
  table.width = 8
  stat.width = 4
  const allOrders = panelStarter('stat')
  allOrders.hide_header = false
  allOrders.title = 'All orders'
  allOrders.source = { kind: 'internal_table', table_id: tableId }
  allOrders.display.stat = { mappings: [{ value: 4, show: { label: 'Four orders' } }], thresholds: [] }
  const kv = createClient(SharedKvService, createTestTransport(baseURL ?? ''))
  const key = `current.${crypto.randomUUID()}`
  const { revision } = await kv.setKey({ key, valueJson: '"00123"' }, auth)
  const current = { id: crypto.randomUUID(), title: 'Current batch', chart: { kind: 'stat' }, query: {},
    source: { kind: 'kv_store', selections: [{ key }] } }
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
  const definitionJson = JSON.stringify({ version: 5, default_range: range, time_zone: 'UTC', panels: [...panels, instructions, current] })
  const { dashboard } = await api.saveDashboard({ name: 'Order activity', definitionJson }, auth)
  if (!dashboard) throw new Error('Dashboard missing')
  const noOrders = { kind: 'custom', start: `${date}01:00:00Z`, end: `${date}02:00:00Z` }
  for (const [measure, expected] of [[{ op: 'avg', column: id('Amount') }, null], [{ op: 'count_rows' }, '0']] as const) {
    const preview = await api.previewPanel({
      panelJson: JSON.stringify({ ...stat, query: { ...stat.query, measures: [measure] }, display: { stat: { null: { label: 'No orders' } } } }),
      rangeJson: JSON.stringify(noOrders),
    }, auth)
    expect(JSON.parse(preview.outcome?.resultJson ?? '')).toMatchObject({ rows: [[expected]] })
  }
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
  let kvQueries = 0
  page.on('request', req => {
    if (req.url().endsWith('DashboardService/QueryKvPanels')) kvQueries++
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
  await expect(page.getByRole('article').filter({ hasText: allOrders.title }).locator('dd')).toHaveText('Four orders')
  const batch = page.getByRole('article').filter({ hasText: current.title })
  await expect(batch.locator('dd')).toHaveText('00123')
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
  await expect(batch.locator('dd')).toHaveText('00123')
  expect(kvQueries).toBe(1)
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await page.getByRole('article').filter({ hasText: allOrders.title }).getByLabel('Edit panel', { exact: true }).click()
  await expect(page.getByRole('dialog').locator('dd')).toHaveText('Four orders')
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel', exact: true }).click()
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Edit', exact: true })).toBeVisible()
  await expect.poll(() => queries.slice().sort()).toEqual([...filteredIds, ...filteredIds, ...allIds].sort())
  await expect(page.getByText(instructions.text)).toBeVisible()
  await kv.deleteKey({ key, revision }, auth)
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
    delete panel.hide_header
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
  // Every visualization can share a single row on a wide dashboard.
  await page.setViewportSize({ width: 1680, height: 900 })
  const compact = await api.saveDashboard({
    name: 'Compact channels', definitionJson: JSON.stringify({
      version: 5, default_range: range, time_zone: 'UTC',
      panels: panels.map(p => ({ ...p, width: 1, height: 'compact' })),
    }),
  }, auth)
  await page.goto(`/dashboards/${compact.dashboard?.id}`)
  const cards = page.getByRole('article')
  await expect(cards.getByRole('button', { name: 'View data', exact: true })).toHaveCount(12)
  await expect(cards.locator('[role="img"] svg')).toHaveCount(10)
  await expect(cards.first().locator('dd')).toHaveText('4')
  await expect(cards.locator('table')).toBeVisible()
  expect(await cards.evaluateAll(elements => new Set(elements.map(el => el.getBoundingClientRect().top)).size)).toBe(1)
  expect(await cards.evaluateAll(elements => elements.every(el => el.scrollWidth <= el.clientWidth))).toBe(true)
  await cards.nth(2).getByLabel('Expand panel').click()
  await expect(page.getByRole('dialog').getByRole('button', { name: 'Select time range' })).toBeVisible()
  await page.keyboard.press('Escape')
  expect(errors).toEqual([])
})

test('resize Rich Text and data panels in both directions and restore sizes after reload', async ({ page, baseURL }) => {
  const { tableId, auth } = await tableFixture(page, baseURL, 'Compact panels', [['Status', Kind.TEXT]], [{ Status: 'OK' }])
  await expect(page.getByRole('heading', { name: 'Compact panels' })).toBeVisible()
  const api = createClient(DashboardService, createTestTransport(baseURL ?? ''))
  const stat = panelStarter('stat')
  stat.source = { kind: 'internal_table', table_id: tableId }
  delete stat.hide_header
  stat.width = 6
  stat.height = 'medium'
  const text = { ...richTextPanel(), title: 'Notes', text: 'Ready', width: 6 }
  const { dashboard } = await api.saveDashboard({
    name: 'Compact panels', definitionJson: JSON.stringify({ version: 4, panels: [text, stat, { ...stat, id: crypto.randomUUID(), width: 4 }] }),
  }, auth)
  if (!dashboard) throw Error('Missing dashboard')
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/dashboards/${dashboard.id}?edit=1`)
  const cards = page.getByRole('article')
  const notes = cards.first()
  await notes.getByRole('button', { name: '1', exact: true }).click()
  await notes.getByLabel('Panel size and actions').click()
  await page.getByRole('dialog', { name: 'Panel size and actions' }).getByRole('button', { name: 'Compact (80px)' }).click()
  await page.keyboard.press('Escape')
  const value = cards.nth(1)
  await value.getByRole('button', { name: '2', exact: true }).click()
  // The narrow header moves the resize handle when it collapses into a menu.
  await expect(value.getByLabel('Panel size and actions')).toBeVisible()
  const handle = value.getByLabel('Resize panel height')
  await handle.hover()
  const rect = await handle.boundingBox()
  if (!rect) throw Error('Missing resize handle')
  await page.mouse.move(rect.x + 10, rect.y + 4)
  await page.mouse.down()
  await page.mouse.move(rect.x + 10, rect.y - 240, { steps: 8 })
  await page.mouse.up()
  await expect.poll(() => value.locator('.panel-body').evaluate(el => el.style.height)).toBe('80px')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(notes.getByLabel('Expand panel')).toBeVisible()
  await page.reload()
  await expect(value.locator('dd')).toHaveText('1')
  // The shorter header gives the body extra room to align both lower edges.
  await expect.poll(() => cards.evaluateAll(els => new Set(els.slice(0, 2).map(el => el.clientHeight)).size)).toBe(1)
  expect(await cards.locator('.panel-body').evaluateAll(els => Math.min(...els.slice(0, 2).map(el => el.clientHeight)))).toBe(80)
  expect(await cards.evaluateAll(els => els[1]!.clientHeight < els[2]!.clientHeight)).toBe(true)
  const saved = await api.getDashboard({ id: dashboard.id }, auth)
  expect(JSON.parse(saved.dashboard?.definitionJson ?? '')).toMatchObject({
    version: 5, panels: [{ width: 1, height: 'compact' }, { width: 2, height_px: 80 }, { width: 4, height: 'medium' }],
  })
  await notes.getByLabel('Expand panel').click()
  await expect(page.getByRole('dialog')).toContainText('Ready')
  await page.keyboard.press('Escape')
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(notes).toHaveCSS('grid-column-start', 'span 12')
})

test('give a panel its own row and align mixed headers when rows are shared', async ({ page, baseURL }) => {
  const { tableId, auth } = await tableFixture(page, baseURL, 'Row layout', [['Status', Kind.TEXT]], [{ Status: 'OK' }])
  await expect(page.getByRole('heading', { name: 'Row layout' })).toBeVisible()
  const api = createClient(DashboardService, createTestTransport(baseURL ?? ''))
  const stat = panelStarter('stat')
  stat.source = { kind: 'internal_table', table_id: tableId }
  stat.title = 'Total'
  stat.width = 4
  stat.height = 'compact'
  const note = (title: string) => ({ ...richTextPanel(), title, description: 'Visible header', text: 'Ready', width: 4, height: 'compact' })
  const panels = [note('First'), stat, note('Third'), note('Fourth')]
  const { dashboard } = await api.saveDashboard({
    name: 'Row layout', definitionJson: JSON.stringify({ version: 5, panels }),
  }, auth)
  if (!dashboard) throw Error('Missing dashboard')
  await page.setViewportSize({ width: 1440, height: 1100 })
  await page.goto(`/dashboards/${dashboard.id}`)
  const cards = page.getByRole('article')
  const save = page.getByRole('button', { name: 'Save', exact: true })
  const edit = page.getByRole('button', { name: 'Edit', exact: true })
  const edges = () => cards.evaluateAll(els => els.map(el => {
    const { top, bottom, width, left } = el.getBoundingClientRect()
    return { top, bottom, width, left }
  }))
  const aligned = async () => {
    await expect(cards).toHaveCount(4)
    await expect.poll(async () => new Set((await edges()).slice(0, 3).map(e => `${e.top}:${e.bottom}`)).size).toBe(1)
  }
  await expect(cards.nth(1).locator('dd')).toHaveText('1')
  await aligned()
  // Check a borderless card as well as a missing header and divider.
  const borderless = await page.addStyleTag({ content: '.dashboard-grid article[aria-label="Total"] { border: none; }' })
  await expect(cards.nth(1)).toHaveCSS('border-top-width', '0px')
  await aligned()
  await borderless.evaluate(el => { el.parentNode?.removeChild(el) })
  await expect(cards.nth(1)).toHaveCSS('border-top-width', '1px')
  const originalWidth = await cards.nth(1).evaluate(el => el.clientWidth)
  await edit.click()
  const rowTargets = page.getByText('Drop on own row', { exact: true })
  const beginDrag = async (index: number) => {
    const title = cards.nth(index).getByRole('heading')
    await title.hover()
    const box = await title.boundingBox()
    if (!box) throw Error('Panel heading missing')
    await page.mouse.down()
    await page.mouse.move(box.x + 12, box.y + 32, { steps: 5 })
    await expect(rowTargets.first()).toBeVisible()
  }
  const dropAt = async (index: number) => {
    const target = await rowTargets.nth(index).boundingBox()
    if (!target) throw Error('Row target missing')
    await page.mouse.move(target.x + 5, target.y + 5, { steps: 5 })
    await page.mouse.move(target.x + 10, target.y + 5)
    await page.mouse.up()
    await expect(rowTargets).toHaveCount(0)
  }
  await beginDrag(1)
  await expect(rowTargets).toHaveCount(3)
  await page.keyboard.press('Escape')
  await page.mouse.up()
  await expect(rowTargets).toHaveCount(0)
  await expect(cards.locator('h2')).toHaveText(['First', 'Total', 'Third', 'Fourth'])
  await beginDrag(1)
  await dropAt(1)
  await expect(cards.locator('h2')).toHaveText(['First', 'Third', 'Total', 'Fourth'])
  await expect(cards.nth(2).getByRole('button', { name: 'Own row' })).toHaveAttribute('aria-pressed', 'true')
  await save.click()
  await expect(edit).toBeVisible()
  await page.reload()
  await expect(cards.nth(2).locator('dd')).toHaveText('1')
  const [first, third, total, fourth] = await edges()
  if (!first || !third || !total || !fourth) throw Error('Missing dashboard panels')
  expect(first.top).toBe(third.top)
  expect(total.top).toBeGreaterThan(first.bottom)
  expect(fourth.top).toBeGreaterThan(total.bottom)
  expect(total.left).toBe(first.left)
  expect(await cards.nth(2).evaluate(el => el.clientHeight)).toBe(80)
  expect(await cards.nth(2).evaluate(el => el.clientWidth)).toBe(originalWidth)
  await page.setViewportSize({ width: 390, height: 844 })
  await expect.poll(async () => new Set((await edges()).map(e => e.top)).size).toBe(4)
  await page.setViewportSize({ width: 1440, height: 1100 })
  await edit.click()
  // Join the isolated row from above using its empty space. The surrounding
  // rows must stay separate even though all four panels are narrow.
  await beginDrag(1)
  const beside = await page.getByText('Place beside', { exact: true }).first().boundingBox()
  if (!beside) throw Error('Missing space beside the panel')
  await page.mouse.move(beside.x + 25, beside.y + 55, { steps: 5 })
  await page.mouse.move(beside.x + 30, beside.y + 55)
  await page.mouse.up()
  await expect(cards.locator('h2')).toHaveText(['First', 'Total', 'Third', 'Fourth'])
  await save.click()
  await expect(edit).toBeVisible()
  await page.reload()
  await expect(cards.nth(1).locator('dd')).toHaveText('1')
  const [above, left, right, below] = await edges()
  if (!above || !left || !right || !below) throw Error('Missing shared row')
  expect(left.top).toBeGreaterThan(above.bottom)
  expect(right.top).toBe(left.top)
  expect(right.left).toBeGreaterThan(left.left)
  expect(below.top).toBeGreaterThan(right.bottom)
  await edit.click()
  // Move left and right within the new row, then back to the first row.
  await cards.nth(2).getByRole('heading').dragTo(cards.nth(1), { targetPosition: { x: 25, y: 65 } })
  await expect(cards.locator('h2')).toHaveText(['First', 'Third', 'Total', 'Fourth'])
  await cards.nth(1).getByRole('heading').dragTo(cards.nth(2), { targetPosition: { x: 390, y: 65 } })
  await expect(cards.locator('h2')).toHaveText(['First', 'Total', 'Third', 'Fourth'])
  await cards.nth(2).getByRole('heading').dragTo(cards.first(), { targetPosition: { x: 390, y: 65 } })
  await expect(cards.locator('h2')).toHaveText(['First', 'Third', 'Total', 'Fourth'])
  await expect(cards.nth(2).getByRole('button', { name: 'Own row' })).toHaveAttribute('aria-pressed', 'true')
  await beginDrag(0)
  await dropAt(-1)
  await expect(cards.locator('h2')).toHaveText(['Third', 'Total', 'Fourth', 'First'])
  const own = cards.last().getByRole('button', { name: 'Own row' })
  await expect(own).toHaveAttribute('aria-pressed', 'true')
  await own.press('Space')
  await expect(own).toHaveAttribute('aria-pressed', 'false')
  await cards.nth(1).getByRole('heading').dragTo(cards.first())
  await expect(cards.locator('h2')).toHaveText(['Total', 'Third', 'Fourth', 'First'])
  await expect(cards.first().getByRole('button', { name: 'Own row' })).toHaveAttribute('aria-pressed', 'false')
  await save.click()
  await expect(edit).toBeVisible()
  await page.reload()
  await expect(cards.first().locator('dd')).toHaveText('1')
  await aligned()
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(cards.first().locator('.panel-body')).toHaveCSS('height', '80px')
  await page.setViewportSize({ width: 1440, height: 1100 })
  await aligned()
  await api.deleteDashboard({ id: dashboard.id }, auth)
})

test('hidden headers leave only the reading or text and keep actions accessible', async ({ page, baseURL, browser }) => {
  const { tableId, auth } = await tableFixture(page, baseURL, 'Header settings', [['Status', Kind.TEXT]], [{ Status: 'OK' }])
  await expect(page.getByRole('heading', { name: 'Header settings' })).toBeVisible()
  const transport = createTestTransport(baseURL ?? '')
  const api = createClient(DashboardService, transport)
  const kv = createClient(SharedKvService, transport)
  const key = 'install_date'
  const { revision } = await kv.setKey({ key, valueType: 'date', valueJson: '"2027-01-02"' }, auth)
  const date = panelStarter('stat')
  date.source = { kind: 'kv_store', selections: [{ key }] }
  delete date.hide_header
  date.query.measures = []
  date.width = 1
  date.height = 'compact'
  date.description = 'Installation date'
  const count = panelStarter('stat')
  delete count.hide_header
  count.source = { kind: 'internal_table', table_id: tableId }
  count.width = 1
  count.height = 'compact'
  const note = { ...richTextPanel(), title: 'Runbook', text: 'Ready', width: 2, height: 'compact' }
  const { dashboard } = await api.saveDashboard({
    name: 'Header settings', definitionJson: JSON.stringify({ version: 5, panels: [date, count, note] }),
  }, auth)
  if (!dashboard) throw Error('Missing dashboard')
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/dashboards/${dashboard.id}?edit=1`)
  const cards = page.getByRole('article')
  const first = cards.first()
  await first.getByLabel('Edit panel', { exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('checkbox', { name: 'Hide panel header' }).check()
  await expect(dialog.locator('dd')).toHaveText('2027-01-02')
  await dialog.getByRole('button', { name: 'Apply panel' }).click()
  await cards.nth(1).getByLabel('Panel size and actions').click()
  await dialog.getByRole('button', { name: 'Hide panel header' }).click()
  await page.keyboard.press('Escape')
  await cards.last().getByLabel('Edit panel', { exact: true }).click()
  await dialog.getByRole('checkbox', { name: 'Hide panel header' }).check()
  await dialog.getByRole('button', { name: 'Apply', exact: true }).click()
  await expect(cards.locator('h2')).toHaveCount(3)
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(first.getByLabel('Edit panel', { exact: true })).toHaveCount(0)
  await page.reload()
  await page.mouse.move(0, 0)
  await expect(first).toHaveAccessibleName('Single value')
  await expect(first).toHaveAccessibleDescription('Installation date')
  await expect(cards.locator('h2')).toHaveCount(0)
  await expect(first).not.toContainText('Installation date')
  await expect(first.locator('dt')).toHaveText('install_date')
  await expect(first.locator('dd')).toHaveText('2027-01-02')
  await expect(cards.nth(1).locator('dd')).toHaveText('1')
  await expect(cards.last()).toContainText('Ready')
  expect(await cards.evaluateAll(els => els.map(el => el.clientHeight))).toEqual([80, 80, 80])
  const actions = first.getByRole('button', { name: 'Panel actions: Single value' })
  await expect(actions).toHaveCSS('opacity', '0')
  await first.hover()
  await expect(actions).toHaveCSS('opacity', '1')
  await actions.click()
  await dialog.getByLabel('View data', { exact: true }).click()
  await expect(dialog.getByRole('cell', { name: '2027-01-02' })).toBeVisible()
  await page.keyboard.press('Escape')
  await page.mouse.move(0, 0)
  await actions.focus()
  await expect(actions).toHaveCSS('opacity', '1')
  await page.keyboard.press('Enter')
  await dialog.getByLabel('Expand panel').click()
  await expect(dialog.getByRole('heading')).toHaveText('Single value')
  await page.keyboard.press('Escape')
  const touch = await browser.newContext({ hasTouch: true, viewport: { width: 390, height: 844 }, storageState: await page.context().storageState() })
  try {
    const mobile = await touch.newPage()
    await mobile.goto(page.url())
    const menu = mobile.getByRole('button', { name: 'Panel actions: Runbook' })
    await expect(menu).toHaveCSS('opacity', '1')
    await menu.tap()
    await mobile.getByLabel('Expand panel').tap()
    await expect(mobile.getByRole('dialog')).toContainText('Ready')
  } finally {
    await touch.close()
  }
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await first.getByLabel('Edit panel', { exact: true }).click()
  await dialog.getByRole('checkbox', { name: 'Hide panel header' }).uncheck()
  await dialog.getByRole('button', { name: 'Apply panel' }).click()
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(first.getByLabel('Expand panel')).toBeVisible()
  await expect(first).toContainText('Installation date')
  await api.deleteDashboard({ id: dashboard.id }, auth)
  await kv.deleteKey({ key, revision }, auth)
})

test('expanded time chart selects each Berlin 02:00 independently on a long axis', async ({ page, baseURL, browser }) => {
  const { tableId, id, auth } = await tableFixture(page, baseURL, 'Autumn sales',
    [['Placed', Kind.TIMESTAMP]], ['00:20', '01:10', '01:40'].map((time) => ({ Placed: `2026-10-25T${time}:00Z` })))
  await expect(page.getByRole('heading', { name: 'Autumn sales' })).toBeVisible()
  const api = createClient(DashboardService, createTestTransport(baseURL ?? ''))
  const line = panelStarter('line')
  const stat = panelStarter('stat')
  delete stat.hide_header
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

test('Last value previews, saves and exports the text from the latest matching row', async ({ page, baseURL }) => {
  const { tableId, id, auth } = await tableFixture(page, baseURL, 'Latest dispatch',
    [['Code', Kind.TEXT], ['Sequence', Kind.INT], ['data', Kind.JSON]],
    [{ Code: '00123', Sequence: 2, data: { value: '00123' } }, { Code: '99999', Sequence: 1, data: { value: '99999' } }])
  await expect(page.getByRole('heading', { name: 'Latest dispatch' })).toBeVisible()
  const api = createClient(DashboardService, createTestTransport(baseURL ?? ''))
  const panel = panelStarter('stat')
  panel.source = { kind: 'internal_table', table_id: tableId }
  delete panel.hide_header
  panel.display.decimals = 2
  const { dashboard } = await api.saveDashboard({
    name: 'Dispatch code', definitionJson: JSON.stringify({ version: 2, panels: [panel] }),
  }, auth)
  if (!dashboard) throw Error('Missing dashboard')
  await page.goto(`/dashboards/${dashboard.id}?edit=1`)
  await page.getByLabel('Edit panel', { exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Edit panel' })
  await dialog.getByLabel('Measure', { exact: true }).click()
  await page.getByRole('option', { name: 'Last value' }).click()
  await dialog.getByLabel('Measure column').click()
  await page.getByRole('option', { name: /^Code/ }).click()
  await expect(dialog.locator('dd')).toHaveText('99999')
  await dialog.getByLabel('Order by', { exact: true }).click()
  await page.getByRole('option', { name: /^Sequence/ }).click()
  await expect(dialog.locator('dd')).toHaveText('00123')
  await dialog.getByLabel('Measure column').click()
  await page.getByRole('option', { name: /^data/ }).click()
  await dialog.getByPlaceholder(/^JSON path,/).fill('value')
  const caption = dialog.locator('dt')
  await expect(caption).toHaveText("Last value of data ->> 'value'")
  const label = dialog.getByLabel('Measure label')
  await label.fill('Latest dispatch')
  await expect(caption).toHaveText('Latest dispatch')
  await label.clear()
  await expect(caption).toHaveText("Last value of data ->> 'value'")
  await label.fill('Dispatch number')
  await expect(caption).toHaveText('Dispatch number')
  await expect(dialog.locator('dd')).toHaveText('00123')
  await dialog.getByRole('button', { name: 'Apply panel' }).click()
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByLabel('Expand panel')).toBeVisible()
  const saved = await api.getDashboard({ id: dashboard.id }, auth)
  expect(JSON.parse(saved.dashboard?.definitionJson ?? '')).toMatchObject({
    version: 5, panels: [{ query: {
      measures: [{ op: 'last', column: id('data'), json_path: 'value', label: 'Dispatch number' }],
      sort: [{ field: id('Sequence'), direction: 'desc' }],
    } }],
  })
  await page.reload()
  await expect(page.locator('article dt')).toHaveText('Dispatch number')
  await expect(page.locator('article dd')).toHaveText('00123')
  await page.getByRole('button', { name: 'View data', exact: true }).click()
  const pending = page.waitForEvent('download')
  await page.getByRole('dialog').getByRole('button', { name: 'JSON' }).click()
  expect(JSON.parse(await readFile(await (await pending).path(), 'utf8'))).toMatchObject({
    columns: [{ label: 'Dispatch number' }], rows: [['00123']],
  })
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
  test('saved results are shared with operators, previews only with authors, both within one tenant', async ({ page, request, baseURL }) => {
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
    stat.display.stat = { mappings: [], thresholds: [{ from: 50, show: { label: 'High', color: 'orange' } }] }
    const range = { kind: 'custom', start: '2026-06-01T10:00:00Z', end: '2026-06-01T12:00:00Z' }
    const note = { ...richTextPanel(), text: 'Read this before using the chart.' }
    const heartbeat = {
      id: crypto.randomUUID(), title: 'Heartbeat', chart: { kind: 'stat' }, query: {},
      source: { kind: 'kv_store', selections: [{ key: 'heartbeat.erp' }] },
      display: { stat: { missing: { label: 'No heartbeat' } } },
    }
    const { dashboard } = await api.saveDashboard({
      name: 'Orders', definitionJson: JSON.stringify({ version: 5, default_range: range, panels: [stat, note, heartbeat] }),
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
        expect(JSON.parse(read.dashboard?.definitionJson ?? '')).toMatchObject({ panels: [expect.anything(), note, { title: 'Heartbeat' }] })
        expect(read.dashboard?.kvPanelsRedacted).toBe(true)
        expect(read.dashboard?.definitionJson).not.toContain('heartbeat.erp')
        expect(read.dashboard?.definitionJson).not.toContain('No heartbeat')
        const batch = { dashboardId: dashboard.id, panelIds: [heartbeat.id], expectedRevision: dashboard.revision }
        await expect(api.queryKvPanels(batch, options)).rejects.toThrow(/permission_denied/)
        expect((await api.queryKvPanels(batch, caller)).outcomes[0]?.status).toBe(PanelQueryStatus.READY)
        if (role === 'editor') {
          await expect(api.previewPanel({ panelJson: JSON.stringify(heartbeat) }, options)).rejects.toThrow(/permission_denied/)
          await expect(api.duplicateDashboard({ sourceId: dashboard.id }, options)).rejects.toThrow(/permission_denied/)
          await expect(api.saveDashboard({ id: dashboard.id, expectedRevision: dashboard.revision, name: 'Orders',
            definitionJson: JSON.stringify({ version: 5, panels: [note] }) }, options)).rejects.toThrow(/permission_denied/)
        }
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
    await page.goto(`/dashboards/${dashboard.id}`)
    await page.getByLabel('Email', { exact: true }).fill('dashboard-editor@example.test')
    await page.getByLabel('Password', { exact: true }).fill(password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const databasePanel = page.getByRole('article').first()
    await expect(databasePanel.locator('dd')).toHaveText(['58', 'High'])
    await expect(page.getByText(note.text)).toBeVisible()
    await expect(page.getByText('No heartbeat', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Edit', exact: true }).click()
    await databasePanel.getByLabel('Edit panel', { exact: true }).click()
    await expect(page.getByRole('dialog').locator('dd')).toHaveText(['58', 'High'], { timeout: 15000 })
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
