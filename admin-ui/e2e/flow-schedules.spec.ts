import { execFileSync } from 'node:child_process'
import { create, toBinary } from '@bufbuild/protobuf'
import { Code, createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { appearanceStorageKey } from '../src/appearance/preferences'
import { presets } from '../src/appearance/presets'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { ColorSchemeMode, GetAppearanceDefaultsResponseSchema } from '../src/gen/wormation/v1/system_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { grpcSuccess } from './grpc'
import { releaseTestTenants } from './tenant-fixture'
import { createTestTransport } from './transport'

test.use({ trace: 'off' })
const slug = 'schedule-comparison'
releaseTestTenants(slug)

test('history follows actual cron runs after deactivation and links to the recorded execution', async ({ page, baseURL }) => {
  const postgres = process.env.E2E_POSTGRES
  if (!postgres || !baseURL) throw Error('Missing isolated smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const runs = createClient(RunService, transport)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Order processing', nodes: [
      { id: 'sync', name: 'Sync orders', type: 'trigger.cron', configJson: '{"expression":"* * * * * *"}' },
      { id: 'audit', name: 'Audit orders', type: 'trigger.cron', configJson: '{"expression":"0 9 * * *"}' },
    ],
  } }, caller)
  if (!flow) throw Error('Missing schedule flow')
  const published = await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
  const active = { flowId: flow.id, expectedPublishedVersion: published.flow?.publishedVersion }
  const { flow: inventory } = await flows.saveFlow({ flow: {
    name: 'Warehouse', nodes: [
      { id: 'check', name: 'Check stock', type: 'trigger.cron', configJson: '{"expression":"*/30 * * * *"}' },
      { id: 'ship', name: 'Send shipments', type: 'trigger.cron', configJson: '{"expression":"0 */2 * * *"}' },
    ],
  } }, caller)
  if (!inventory) throw Error('Missing upcoming schedules')
  try {
    const live = await versions.publishFlow({ flowId: inventory.id, expectedDraftVersion: inventory.draftVersion }, caller)
    await versions.setFlowActive({ flowId: inventory.id, expectedPublishedVersion: live.flow?.publishedVersion, enabled: true }, caller)
    await versions.setFlowActive({ ...active, enabled: true }, caller)
    const finished = async () => (await runs.listExecutions({ flowId: flow.id, source: 'cron', status: 'succeeded' }, caller))
      .executions.find(run => run.triggerNodeId === 'sync')
    await expect.poll(finished, { timeout: 15000 }).toBeDefined()
    await versions.setFlowActive({ ...active, enabled: false }, caller)
    const actual = await finished()
    if (!actual) throw Error('Missing recorded run')
    // Populate the previous hours using the same snapshot. Include a mixed
    // group and a second trigger so the UI must use node identity.
    execFileSync('docker', ['exec', postgres, 'psql', '-U', 'wormation', '-v', 'ON_ERROR_STOP=1', '-c', `
      SET wormation.behavior_epoch = '1';
      SET wormation.approval_version = '2';
      INSERT INTO runs(tenant_id,flow_id,trigger,trigger_node,definition,status,created_at,started_at,finished_at)
      SELECT tenant_id,flow_id,trigger,CASE WHEN n % 6 = 0 THEN 'audit' ELSE 'sync' END,definition,
             CASE WHEN n IN (7,14) AND k = 0 THEN 'failed'::run_status ELSE status END,
             created_at - n * interval '1 hour' - k * interval '1 minute',
             started_at - n * interval '1 hour' - k * interval '1 minute',
             finished_at - n * interval '1 hour' - k * interval '1 minute'
        FROM runs CROSS JOIN generate_series(1,23) n
        CROSS JOIN LATERAL generate_series(0,CASE WHEN n % 5 = 0 OR n = 7 THEN 3 ELSE 0 END) k
       WHERE id = '${actual.id}';
      INSERT INTO runs(tenant_id,flow_id,trigger,trigger_node,definition,status,created_at)
      SELECT tenant_id,id,'cron','check',definition,'succeeded',now() - n * interval '30 minutes'
        FROM flows CROSS JOIN generate_series(1,36) n WHERE id = '${inventory.id}'`])
    await page.setViewportSize({ width: 1280, height: 900 })
    await page.goto('/flows/schedules')
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const history = page.getByRole('region', { name: 'Schedule timeline' })
    const state = page.getByRole('combobox', { name: 'Schedule state' })
    await expect(state).toHaveText('Active')
    await expect(history.getByRole('button', { name: 'Inspect Check stock in Warehouse' })).toBeVisible()
    await expect(history.getByText('Order processing')).toHaveCount(0)
    await state.click()
    await page.getByRole('option', { name: 'All states' }).click()
    await expect(page).toHaveURL(/state=all/)
    await expect(history.getByRole('button', { name: 'Inspect Audit orders in Order processing' })).toContainText('Inactive')
    await expect(page.getByText('History', { exact: true })).toHaveCount(0)
    const inspect = history.getByRole('button', { name: 'Inspect Sync orders in Order processing' })
    await expect(inspect).toBeVisible()
    await expect(history.getByRole('button', { name: /Check stock: .*scheduled/ }).first()).toBeVisible()
    await expect(history.getByRole('button', { name: /Check stock: .*succeeded/ }).first()).toBeVisible()
    await expect(history.getByText('Now')).toBeVisible()
    if (process.env.SCHEDULE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SCHEDULE_SCREENSHOTS}/combined.png` })
    await history.getByRole('button', { name: /Sync orders: 3 succeeded, 1 failed/ }).first().press('Enter')
    const dialog = page.getByRole('dialog')
    await expect(dialog.getByRole('link')).toHaveCount(4)
    await dialog.getByRole('button', { name: 'Failures only' }).click()
    await expect(dialog.getByRole('link')).toHaveCount(1)
    await expect(dialog.getByRole('link')).toContainText(/failed/i)
    await page.keyboard.press('Escape')
    await page.getByText('Calendar', { exact: true }).click()
    await page.getByText('Month', { exact: true }).click()
    await expect(state).toHaveText('All states')
    const calendar = page.getByRole('region', { name: 'Schedule calendar' })
    const agenda = calendar.getByRole('complementary', { name: 'Selected interval' })
    await expect(agenda).toContainText('Recorded')
    await expect(agenda).toContainText('Success rate')
    await expect(calendar.getByRole('button', { name: /upcoming|starts from/ }).first()).toBeVisible()
    if (process.env.SCHEDULE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SCHEDULE_SCREENSHOTS}/combined-month.png` })
    await agenda.getByRole('button', { name: /Sync orders.*succeeded/ }).first().press('Enter')
    await expect(dialog.getByRole('link').first()).toBeVisible()
    await page.keyboard.press('Escape')
    if (await calendar.getByRole('button', { name: 'Latest failure' }).count()) {
      await calendar.getByRole('button', { name: 'Latest failure' }).click()
      await expect(agenda).toContainText('failed')
    }
    await page.getByText('Timeline', { exact: true }).click()
    await page.getByRole('button', { name: 'Now', exact: true }).click()
    await page.getByRole('button', { name: 'Previous period' }).click()
    await expect(page).toHaveURL(/at=/)
    await expect(history.getByText('Now')).toHaveCount(0)
    await page.getByRole('button', { name: 'Now', exact: true }).click()
    await expect(inspect).toBeVisible()
    await page.getByRole('combobox', { name: 'Run outcome' }).click()
    await page.getByRole('option', { name: 'Failed' }).click()
    await expect(history.getByRole('button', { name: /Sync orders: 1 failed/ })).toHaveCount(2)
    await expect(history.getByRole('button', { name: /Sync orders: .*succeeded/ })).toHaveCount(0)
    await page.getByRole('combobox', { name: 'Run outcome' }).click()
    await page.getByRole('option', { name: 'All outcomes' }).click()
    await expect(inspect).toBeVisible()
    await page.setViewportSize({ width: 375, height: 812 })
    await page.getByText('1h', { exact: true }).click()
    await expect(page).toHaveURL(/hours=1/)
    await expect(inspect).toBeVisible()
    await expect(history.getByText('Now')).toBeInViewport()
    if (process.env.SCHEDULE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SCHEDULE_SCREENSHOTS}/mobile-history.png` })
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375)
    await inspect.click()
    await dialog.locator(`a[href="/flows/${flow.id}?run=${actual.id}"]`).click()
    await expect(page).toHaveURL(new RegExp(`run=${actual.id}`))
  } finally {
    await flows.archiveFlow({ id: flow.id }, caller)
    await flows.archiveFlow({ id: inventory.id }, caller)
  }
})

test('compare published schedules, inspect grouped starts and open the correct node', async ({ page, request, baseURL }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token, user } = await auth.login(account)
  if (!user) throw new Error('Missing fixture owner')
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const trigger = (id: string, name: string, expression: string) => ({
    id, name, type: 'trigger.cron', configJson: JSON.stringify({ expression, timezone: 'Europe/Berlin' }),
  })
  const ids: string[] = []
  for (const [name, nodes] of [
    ['Warehouse', [trigger('cleanup', 'Clean staging', '*/30 * * * *'), trigger('orders', 'Import orders', '0 9 * * *')]],
    ['Reporting', [trigger('report', 'Daily report', '0 9 * * *'), trigger('sync', 'Refresh stock', '*/5 * * * *')]],
    ['Billing', [trigger('month', 'Month end', '0 0 1 * *')]],
  ] as const) {
    const { flow } = await flows.saveFlow({ flow: { name, nodes: [...nodes] } }, caller)
    if (!flow) throw new Error('Missing schedule flow')
    ids.push(flow.id)
    const published = await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
    if (name !== 'Billing') {
      await versions.setFlowActive({ flowId: flow.id, enabled: true, expectedPublishedVersion: published.flow?.publishedVersion }, caller)
    }
  }
  const params = { flowId: ids[0], from: '2035-01-02T07:00:00Z', to: '2035-01-02T19:00:00Z', granularity: 'timeline' }
  const inventory = await flows.listSchedules(params, caller)
  expect(inventory.schedules.map(s => s.nodeId)).toEqual(['cleanup', 'orders'])
  async function mcp(token: string, flowId: string, activity = '') {
    const response = await request.post('/mcp', {
      headers: { Authorization: `Bearer ${token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
      data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'list_schedules', arguments: {
        flow_id: flowId, from: params.from, to: params.to, granularity: params.granularity, activity,
      } } },
    })
    const body: unknown = await response.json()
    return body
  }
  const grant = await auth.issueApiToken({ name: 'Schedule reader', scopes: ['flows:read'] }, caller)
  try {
    await expect(flows.listSchedules({ ...params, activity: 'all' }, { headers: { Authorization: `Bearer ${grant.token}` } }))
      .rejects.toMatchObject({ code: Code.PermissionDenied })
    expect(await mcp(grant.token, ids[0], 'all')).toMatchObject({ result: { isError: true } })
    expect(await mcp(grant.token, ids[0])).toMatchObject({ result: { structuredContent: { schedules: inventory.schedules.map(s => ({
      flow_id: s.flowId, node_id: s.nodeId, state: s.state, expression: s.expression,
      starts: s.starts.map(b => ({ first_at: b.firstAt, count: b.count })),
    })) } } })
  } finally {
    await auth.revokeApiToken({ id: grant.metadata?.id }, caller)
  }
  const operator = await auth.issueApiToken({ name: 'Schedule operator', scopes: ['flows:read', 'runs:read'] }, caller)
  try {
    expect(await mcp(operator.token, ids[0], 'all')).toMatchObject({ result: { structuredContent: {
      history_available: true, schedules: inventory.schedules.map(s => ({ node_id: s.nodeId, runs: [] })),
    } } })
  } finally {
    await auth.revokeApiToken({ id: operator.metadata?.id }, caller)
  }
  const denied = await auth.issueApiToken({ name: 'Runs only', scopes: ['runs:read'] }, caller)
  try {
    await expect(flows.listSchedules({}, { headers: { Authorization: `Bearer ${denied.token}` } })).rejects.toMatchObject({ code: Code.PermissionDenied })
    expect(await mcp(denied.token, ids[0])).toMatchObject({ result: { isError: true } })
  } finally {
    await auth.revokeApiToken({ id: denied.metadata?.id }, caller)
  }
  const custom = '11111111-1111-4111-8111-111111111111'
  await page.route('**/GetAppearanceDefaults', route => grpcSuccess(route, toBinary(
    GetAppearanceDefaultsResponseSchema, create(GetAppearanceDefaultsResponseSchema, {
      defaults: { lightScheme: 1, darkScheme: 1, cornerRadiusPx: 6 },
      customSchemes: [{ id: custom, name: 'Plum', mode: ColorSchemeMode.LIGHT, tokens: { ...presets['default-light'], primary: '#602080' } }],
    }),
  )))
  await page.setViewportSize({ width: 1280, height: 900 })
  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('link', { name: 'Overview', exact: true }).click()
  await page.getByRole('link', { name: 'Schedules', exact: true }).press('Enter')
  const state = page.getByRole('combobox', { name: 'Schedule state' })
  await expect(state).toHaveText('Active')
  await expect(page.getByRole('button', { name: 'Inspect Import orders in Warehouse' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Inspect Month end in Billing' })).toHaveCount(0)
  await state.click()
  await page.getByRole('option', { name: 'Inactive', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Inspect Month end in Billing' })).toContainText('Inactive')
  await expect(page.getByRole('button', { name: 'Inspect Import orders in Warehouse' })).toHaveCount(0)
  await page.goto(`/flows/schedules?zone=Europe%2FBerlin&at=${params.from}`)
  const region = page.getByRole('region', { name: 'Schedule timeline' })
  const mark = (name: string) => region.getByRole('button', { name: new RegExp(`^${name}:`) }).first()
  await expect(mark('Import orders')).toBeVisible()
  expect((await mark('Import orders').boundingBox())?.x).toBe((await mark('Daily report').boundingBox())?.x)
  async function applyScheme(scheme: string) {
    await page.evaluate(({ key, scheme }) => {
      const mode = scheme === 'default-dark' ? 'dark' : 'light'
      const newValue = JSON.stringify({ mode, [`${mode}Scheme`]: scheme })
      localStorage.setItem(key, newValue)
      window.dispatchEvent(new StorageEvent('storage', { storageArea: localStorage, key, newValue }))
    }, { key: appearanceStorageKey, scheme })
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme)
    await page.evaluate(() => Promise.allSettled(document.getAnimations().filter(a => a instanceof CSSTransition).map(a => a.finished)))
  }
  const schemes = ['default-light', 'default-dark', `custom-${custom}`]
  for (const scheme of schemes) {
    await applyScheme(scheme)
    if (process.env.SCHEDULE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SCHEDULE_SCREENSHOTS}/${scheme}.png` })
  }
  await page.getByRole('button', { name: 'Refresh', exact: true }).click()
  await expect(mark('Import orders').locator('span')).toHaveCSS('border-top-color', 'rgb(96, 32, 128)')
  await mark('Refresh stock').click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText(/projected starts/)).toBeVisible()
  await expect(dialog.locator('button[aria-pressed=true]')).toBeVisible()
  await page.keyboard.press('Escape')
  for (const zoom of ['1h', '6h', '24h', '12h']) {
    await page.getByText(zoom, { exact: true }).click()
    await expect(region).toBeVisible()
  }
  await page.getByText('Calendar', { exact: true }).click()
  const calendar = page.getByRole('region', { name: 'Schedule calendar' })
  await expect(calendar).toContainText('Import orders')
  const agenda = calendar.getByRole('complementary', { name: 'Selected interval' })
  await expect(agenda).toContainText('16 starts from 4 schedules')
  await expect(agenda).toContainText('4 start together')
  const selected = calendar.locator('.slot[aria-pressed=true]')
  await expect(selected).toHaveText('16')
  for (const scheme of schemes) {
    await applyScheme(scheme)
    await expect(selected).toBeVisible()
    if (process.env.SCHEDULE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SCHEDULE_SCREENSHOTS}/week-${scheme}.png`, fullPage: true })
  }
  if (process.env.SCHEDULE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SCHEDULE_SCREENSHOTS}/week.png` })
  await agenda.getByRole('button', { name: /Hide Refresh stock/ }).click()
  await expect(agenda).toContainText('4 starts from 3 schedules')
  await agenda.getByRole('button', { name: /Hide Clean staging/ }).click()
  await expect(agenda).toContainText('2 starts from 2 schedules')
  await calendar.getByRole('button', { name: 'First empty hour' }).click()
  await expect(agenda).toContainText('No upcoming starts here')
  await page.getByRole('button', { name: 'Show Refresh stock in Reporting' }).click()
  await expect(agenda).toContainText('12 starts from 1 schedule')
  await page.getByRole('button', { name: 'Show Clean staging in Warehouse' }).click()
  await calendar.getByRole('button', { name: /Busiest hour/ }).click()
  await calendar.getByText('Schedules', { exact: true }).click()
  await expect(selected).toHaveText('4')
  await selected.press('ArrowDown')
  await page.keyboard.press('Enter')
  await expect(agenda).toContainText('14 starts from 2 schedules')
  await agenda.getByRole('button', { name: 'Open day' }).click()
  await expect(agenda).toContainText('10:00 GMT+1 – 10:15 GMT+1')
  await page.goBack()
  await expect(agenda).toContainText('14 starts from 2 schedules')
  await agenda.getByRole('button', { name: '1h timeline' }).click()
  await expect(page).toHaveURL(/hours=1(&|$)/)
  await page.goBack()
  await expect(agenda).toContainText('14 starts from 2 schedules')
  await calendar.getByRole('button', { name: /Busiest hour/ }).click()
  await expect(agenda).toContainText('16 starts from 4 schedules')
  await calendar.getByText('Starts', { exact: true }).click()
  await page.getByText('Month', { exact: true }).click()
  await expect(agenda).toContainText('150+ starts from 4 schedules')
  if (process.env.SCHEDULE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SCHEDULE_SCREENSHOTS}/month.png` })
  await agenda.getByRole('button', { name: 'Open day' }).click()
  await expect(page).toHaveURL(/view=day/)
  await expect(calendar).toContainText('Import orders')
  if (process.env.SCHEDULE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SCHEDULE_SCREENSHOTS}/day.png` })
  for (const [label, flow, node] of [['Import orders', ids[0], 'orders'], ['Daily report', ids[1], 'report']]) {
    await calendar.getByRole('button', { name: new RegExp(label) }).first().press('Enter')
    const open = dialog.getByRole('link', { name: 'Open node' })
    await expect(open).toHaveAttribute('href', `/flows/${flow}?focusNode=${node}`)
    await expect(dialog.getByRole('link', { name: /Schedule executions/ })).toHaveAttribute('href', `/executions?flow=${flow}&source=cron`)
    await open.click()
    await expect(page.locator(`#${node}-timezone`)).toHaveText('Europe/Berlin')
    await page.goBack()
  }
  await page.setViewportSize({ width: 375, height: 812 })
  await expect(agenda).toContainText('6 starts from 4 schedules')
  if (process.env.SCHEDULE_SCREENSHOTS) await page.screenshot({ path: `${process.env.SCHEDULE_SCREENSHOTS}/mobile.png` })
  await calendar.getByRole('button', { name: /First start/ }).click()
  await expect(agenda).toBeFocused()
  await agenda.getByRole('button', { name: 'Grid' }).click()
  await expect(selected).toBeFocused()
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375)
  await page.getByRole('searchbox', { name: 'Search schedules' }).fill('Refresh stock')
  await expect(page).toHaveURL(/q=Refresh\+stock/)
  await expect(calendar).not.toContainText('Import orders')
  await expect(calendar).toContainText('Refresh stock')
  await page.getByText('Timeline', { exact: true }).click()
  await expect(region).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375)
  await page.goBack()
  await expect(calendar).toContainText('Refresh stock')

  const team = createClient(TeamService, transport)
  const { tenantId } = await team.createTenant({ name: 'Schedule comparison', slug }, caller)
  await team.switchTenant({ tenantId }, caller)
  const { flow } = await flows.saveFlow({ flow: { name: 'Warehouse', nodes: [trigger('orders', 'Import orders', '0 12 * * *')] } }, caller)
  if (!flow) throw new Error('Missing secondary flow')
  await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
  const other = await auth.issueApiToken({ name: 'Secondary schedule reader', scopes: ['flows:read'] }, caller)
  try {
    expect((await flows.listSchedules(params, caller)).schedules).toEqual([])
    expect(await mcp(other.token, ids[0])).toMatchObject({ result: { structuredContent: { schedules: [] } } })
    expect((await flows.listSchedules({}, caller)).schedules).toMatchObject([{ flowId: flow.id, expression: '0 12 * * *' }])
    expect(await mcp(other.token, flow.id)).toMatchObject({ result: { structuredContent: { schedules: [{ flow_id: flow.id, expression: '0 12 * * *' }] } } })
  } finally {
    await auth.revokeApiToken({ id: other.metadata?.id }, caller)
    await team.switchTenant({ tenantId: user.tenantId }, caller)
    for (const id of ids) await flows.archiveFlow({ id }, caller)
  }
})
