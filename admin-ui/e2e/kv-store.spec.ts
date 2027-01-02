import { createClient } from '@connectrpc/connect'
import { createGrpcWebTransport } from '@connectrpc/connect-web'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { SharedKvService } from '../src/gen/wormation/v1/kv_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { createTestTransport } from './transport'

test('a stale Test client cannot create a shared key when live=false is omitted', async ({ baseURL }) => {
  if (!baseURL) throw Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const stale = createClient(SharedKvService, createGrpcWebTransport({
    baseUrl: baseURL,
    fetch: (url, init) => fetch(String(url).replace('SharedKvService/', 'KvService/'), init),
  }))
  const key = 'old-client'
  await expect(stale.setKey({ key, valueJson: '123' }, caller)).rejects.toThrow('Upgrade your client')
  expect((await createClient(SharedKvService, transport).listKeys({ prefix: key }, caller)).entries).toHaveLength(0)
})

test('calendar and local time values keep their type in the editor, API and preview', async ({ page, baseURL }) => {
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const kv = createClient(SharedKvService, transport)
  const flows = createClient(FlowService, transport)
  await page.goto('/kv-store')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const dialog = page.getByRole('dialog')
  for (const [kind, value] of [['date', '2028-02-29'], ['datetime', '2028-02-29T09:30']]) {
    const key = `calendar.${kind}`
    await page.getByRole('button', { name: 'New key' }).click()
    await dialog.getByLabel('Key', { exact: true }).fill(key)
    await dialog.getByLabel('Type').selectOption(kind)
    await dialog.getByLabel('Value', { exact: true }).fill(value)
    await dialog.getByRole('button', { name: 'Save' }).click()
    await expect(dialog).toBeHidden()
    const stored = await kv.getKey({ key }, caller)
    expect(stored.metadata?.kind).toBe(kind)
    expect(stored.valueJson).toBe(JSON.stringify(kind === 'date' ? value : `${value}:00`))
    for (const timezone of ['Pacific/Auckland', 'America/Los_Angeles']) {
      expect((await flows.previewExpression({ expression: `{{ kv('${key}') }}`, timezone }, caller)).resultJson).toBe(stored.valueJson)
    }
    await page.getByRole('button', { name: key, exact: true }).click()
    await expect(dialog.getByLabel('Type')).toHaveValue(kind)
    await expect(dialog.getByLabel('Value', { exact: true })).toHaveValue(value)
    await page.keyboard.press('Escape')
    await expect(dialog).toBeHidden()
  }
})

test('new Get nodes save Value only and can switch to Full result', async ({ page, baseURL }) => {
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const key = 'read.example'
  const { revision } = await createClient(SharedKvService, transport).setKey({ key, valueJson: '"bar"' }, caller)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Get output', nodes: [{ id: 'start', name: 'Start', type: 'trigger.start', configJson: '{}' }],
  } }, caller)
  if (!flow) throw Error('Missing flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'Add a node after Start', exact: true }).click()
  await page.getByRole('combobox', { name: 'Search nodes' }).fill('KV Store')
  await page.getByRole('option').filter({ has: page.getByText('KV Store', { exact: true }) }).click()
  const output = page.locator('[id$="-getOutput"]')
  await expect(output).toContainText('Value only')
  await page.locator('input[id$="-key"]').fill(key)
  await page.locator('input[id$="-resultField"]').fill('myValue')
  const check = async (label: string, expected: unknown) => {
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    await page.reload()
    await page.locator('.rm-node').filter({ hasText: 'KV Store' }).locator('.node-tile').last().dblclick()
    await expect(output).toContainText(label)
    const { flow: draft } = await flows.getFlow({ id: flow.id }, caller)
    const read = draft?.nodes.find(node => node.type === 'core.kvStore')
    if (!read) throw Error('Missing saved Get node')
    const { runId } = await runs.startRun({ flowId: flow.id, draft, inputJson: '{"id":7,"myValue":"old"}' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    const result = await runs.getNodeData({ runId, nodeId: read.id, side: DataSide.OUTPUT }, caller)
    expect(JSON.parse(result.itemsJson)).toEqual([{ id: 7, myValue: expected }])
  }
  await check('Value only', 'bar')
  await output.click()
  await page.getByRole('option', { name: 'Full result', exact: true }).click()
  await check('Full result', { key, found: true, value: 'bar', revision, expiresAt: null })
})

test('Set accepts plain text and shows the saved data type', async ({ page, baseURL }) => {
  test.slow()
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const kv = createClient(SharedKvService, transport)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Write shared text', nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'write', name: 'Write key', type: 'core.kvStore', behaviorVersion: 1, x: 310, configJson: '{"key":"foo"}' },
    ], edges: [{ from: 'start', to: 'write' }],
  } }, caller)
  if (!flow) throw Error('Missing flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const open = () => page.locator('.rm-node').filter({ hasText: 'Write key' }).locator('.node-tile').last().dblclick()
  await open()
  // An existing definition without getOutput keeps its metadata.
  await expect(page.locator('#write-getOutput')).toContainText('Full result')
  await page.locator('#write-operation').click()
  await page.getByRole('option', { name: 'Set', exact: true }).click()
  await expect(page.locator('#write-getOutput')).toHaveCount(0)
  const type = page.locator('#write-valueType')
  await expect(type).toContainText('Text')
  const input = page.locator('#write-value')
  const roundTrip = async (label: string, value: string, json: string) => {
    if (label === 'Boolean') await input.selectOption(value)
    else if (label !== 'Null') await input.fill(value)
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    await page.reload()
    await open()
    await expect(type).toContainText(label)
    if (label === 'Null') await expect(input).toHaveCount(0)
    else await expect(input).toHaveValue(value)
    const { flow: draft } = await flows.getFlow({ id: flow.id }, caller)
    const { runId } = await runs.startRun({ flowId: flow.id, draft, inputJson: '{}' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    expect((await kv.getKey({ key: 'foo' }, caller)).valueJson).toBe(json)
  }
  await roundTrip('Text', 'bar', '"bar"')
  await kv.setKey({ key: 'picker.day', valueType: 'date', valueJson: '"2028-02-29"' }, caller)
  await page.getByText('Choose an existing key', { exact: true }).click()
  await page.getByLabel('Search keys').fill('picker.')
  await expect(page.getByRole('button', { name: 'picker.day Date', exact: true })).toBeVisible()
  await page.getByText('Choose an existing key', { exact: true }).click()
  await roundTrip('Text', '00123', '"00123"')
  for (const [label, control] of [['Number', 'number'], ['Date', 'date'], ['Date and time', 'datetime-local'], ['Boolean', 'select'], ['Object', 'textarea'], ['Array', 'textarea'], ['Null', 'hidden']]) {
    if (await input.evaluate(el => el instanceof HTMLInputElement)) await input.clear()
    await type.click()
    await page.getByRole('option', { name: label, exact: true }).click()
    if (control === 'hidden') await expect(input).toHaveCount(0)
    else if (control === 'select' || control === 'textarea') await expect(page.locator(`${control}#write-value`)).toBeVisible()
    else await expect(input).toHaveAttribute('type', control)
    if (label === 'Number') await roundTrip(label, '0', '0')
    if (label === 'Boolean') await roundTrip(label, 'false', 'false')
    if (label === 'Null') await roundTrip(label, '', 'null')
  }
  await type.click()
  await page.getByRole('option', { name: 'Number', exact: true }).click()
  await page.getByRole('group', { name: 'Value value mode', exact: true }).getByRole('button', { name: 'Expression', exact: true }).click()
  const inline = page.locator('.cm-content[aria-label="Value"]')
  await inline.fill("{{ kv('picker.")
  await inline.press('End')
  await inline.press('Control+Space')
  await expect(page.getByRole('option', { name: /^picker\.day/ })).toBeVisible()
  await inline.press('Escape')
  await inline.fill("{{ kv('picker.day') }}")
  await page.getByRole('button', { name: 'Expand expression and preview' }).click()
  await expect(page.getByText('Expected Number, received Text.', { exact: true })).toBeVisible()
})

test('Tables and KV open directly and two workflows read the edited shared key', async ({ page, baseURL, context }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const kv = createClient(SharedKvService, transport)
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  await context.grantPermissions(['clipboard-write', 'clipboard-read'])
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/tables')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).press('Enter')
  await expect(page.getByRole('heading', { name: 'Tables' })).toBeVisible()
  const nav = page.getByRole('navigation', { name: 'Main navigation' })
  const current = nav.locator('a[aria-current=page]')
  await expect(current).toHaveText('Tables')
  await nav.getByRole('link', { name: 'KV', exact: true }).press('Enter')
  await expect(page).toHaveURL(/\/kv-store$/)
  await expect(page.getByRole('heading', { name: 'Key-Value Store' })).toBeVisible()
  await expect(current).toHaveText('KV')
  await page.setViewportSize({ width: 390, height: 844 })
  const openMenu = page.getByRole('button', { name: 'Open navigation' })
  await openMenu.press('Enter')
  await expect(current).toHaveText('KV')
  await nav.getByRole('link', { name: 'Tables', exact: true }).press('Enter')
  await expect(page).toHaveURL(/\/tables$/)
  await openMenu.press('Enter')
  await expect(current).toHaveText('Tables')
  await nav.getByRole('link', { name: 'KV', exact: true }).press('Enter')
  await expect(page).toHaveURL(/\/kv-store$/)
  await page.getByRole('button', { name: 'New key' }).press('Enter')
  const dialog = page.getByRole('dialog')
  const key = 'orders.pageSize'
  await dialog.getByLabel('Key', { exact: true }).fill(key)
  await dialog.getByLabel('Type').selectOption({ label: 'Number' })
  await dialog.getByLabel('Value', { exact: true }).fill('50')
  const save = dialog.getByRole('button', { name: 'Save' })
  await save.press('Enter')
  const row = page.getByRole('row').filter({ hasText: key })
  await row.getByRole('button', { name: 'Copy expression' }).press('Enter')
  const expression = await page.evaluate(() => navigator.clipboard.readText())
  expect(expression).toBe("{{ kv('orders.pageSize') }}")
  expect((await flows.previewExpression({ expression }, caller)).resultJson).toBe('50')
  const drafts = []
  for (const name of ['Orders A', 'Orders B']) {
    const { flow } = await flows.saveFlow({ flow: { name, nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'read', type: 'core.set', configJson: JSON.stringify({ assignments: [{ name: 'size', type: 'number', value: expression }] }), x: 300 },
    ], edges: [{ from: 'start', to: 'read' }] } }, caller)
    if (!flow) throw new Error('Missing saved flow')
    drafts.push(flow)
  }
  for (const size of [50, 75]) {
    if (size === 75) {
      await row.getByRole('button', { name: key }).click()
      await dialog.getByLabel('Value', { exact: true }).fill('75')
      await save.click()
      await expect(dialog).toBeHidden()
    }
    for (const draft of drafts) {
      const { runId } = await runs.startRun({ flowId: draft.id, draft, inputJson: '{}' }, caller)
      await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
      const result = await runs.getNodeData({ runId, nodeId: 'read', side: DataSide.OUTPUT }, caller)
      expect(JSON.parse(result.itemsJson)).toEqual([{ size }])
    }
  }
  await row.getByRole('button', { name: key }).click()
  await dialog.getByLabel('Value', { exact: true }).fill('80')
  const { metadata } = await kv.getKey({ key }, caller)
  await kv.setKey({ key, valueJson: '81', revision: metadata?.revision }, caller)
  await save.click()
  await expect(dialog.getByRole('alert')).toContainText('Reload')
  await expect(dialog.getByLabel('Value', { exact: true })).toHaveValue('80')
  await dialog.getByRole('button', { name: 'Reload' }).click()
  await page.getByRole('button', { name: 'Discard', exact: true }).click()
  await expect(dialog.getByLabel('Value', { exact: true })).toHaveValue('81')
  await dialog.getByRole('button', { name: 'Delete' }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Delete' }).click()
  await expect(page.getByText('Key deleted', { exact: true })).toBeVisible()
  await expect(dialog).toBeHidden()
  await expect(row).toHaveCount(0)
  expect((await flows.previewExpression({ expression: "{{ kv('orders.pageSize') ?? 25 }}" }, caller)).resultJson).toBe('25')
})

test('viewers can page through shared metadata and inspect values without editing', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const team = createClient(TeamService, transport)
  const viewer = { email: 'kv-reader@example.test', password: 'viewer-browser-test-password' }
  const invitation = await team.invite({ email: viewer.email, role: 'viewer' }, caller)
  await team.redeemInvitation({ token: invitation.token, displayName: 'KV reader', password: viewer.password })
  const kv = createClient(SharedKvService, transport)
  for (let i = 0; i < 50; i++) {
    await kv.setKey({ key: `paging.${100 + i}`, valueJson: 'false' }, caller)
  }
  const key = 'paging.150'
  await kv.setKey({ key, valueJson: '"00123"' }, caller)
  await page.goto('/kv-store')
  await page.getByLabel('Email', { exact: true }).fill(viewer.email)
  await page.getByLabel('Password', { exact: true }).fill(viewer.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByText(/Read-only access/)).toBeVisible()
  await expect(page.getByRole('button', { name: 'New key' })).toHaveCount(0)
  await page.getByLabel('Key prefix').fill('paging.')
  await page.getByRole('button', { name: 'Next', exact: true }).click()
  await expect(page.getByRole('button', { name: /Live runs|Test runs/ })).toHaveCount(0)
  await expect(page.getByRole('row').filter({ hasText: key })).toContainText('Text')
  await page.getByRole('button', { name: key }).click()
  await expect(page.getByLabel('Value', { exact: true })).toHaveValue('00123')
  await expect(page.getByLabel('Value', { exact: true })).toBeDisabled()
  await expect(page.getByRole('button', { name: 'Save' })).toHaveCount(0)
})
