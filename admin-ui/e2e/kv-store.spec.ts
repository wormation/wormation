import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { KvService } from '../src/gen/wormation/v1/kv_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { createTestTransport } from './transport'

test('Tables and KV open directly and two workflows read the edited Test key', async ({ page, baseURL, context }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const kv = createClient(KvService, transport)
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

test('viewers can page through Test metadata and inspect Live values without editing', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const team = createClient(TeamService, transport)
  const viewer = { email: 'kv-reader@example.test', password: 'viewer-browser-test-password' }
  const invitation = await team.invite({ email: viewer.email, role: 'viewer' }, caller)
  await team.redeemInvitation({ token: invitation.token, displayName: 'KV reader', password: viewer.password })
  const kv = createClient(KvService, transport)
  for (let i = 0; i <= 50; i++) {
    await kv.setKey({ key: `paging.${100 + i}`, valueJson: 'false' }, caller)
  }
  const key = 'paging.150'
  await kv.setKey({ key, live: true, valueJson: '"00123"' }, caller)
  await page.goto('/kv-store')
  await page.getByLabel('Email', { exact: true }).fill(viewer.email)
  await page.getByLabel('Password', { exact: true }).fill(viewer.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByText(/Read-only access/)).toBeVisible()
  await expect(page.getByRole('button', { name: 'New key' })).toHaveCount(0)
  await page.getByLabel('Key prefix').fill('paging.')
  await page.getByRole('button', { name: 'Next', exact: true }).click()
  await expect(page.getByRole('row').filter({ hasText: key })).toContainText('boolean')
  await page.getByRole('button', { name: 'Live runs' }).click()
  await expect(page.getByRole('row').filter({ hasText: key })).toContainText('string')
  await page.getByRole('button', { name: key }).click()
  await expect(page.getByLabel('Value', { exact: true })).toHaveValue('00123')
  await expect(page.getByLabel('Value', { exact: true })).toBeDisabled()
  await expect(page.getByRole('button', { name: 'Save' })).toHaveCount(0)
})
