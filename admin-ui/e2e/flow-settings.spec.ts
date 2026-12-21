import { execFileSync } from 'node:child_process'
import { Code, createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'

import { presets } from '../src/appearance/presets'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { FlowPackageService } from '../src/gen/wormation/v1/flow_package_pb'
import { ColorSchemeMode, SystemService } from '../src/gen/wormation/v1/system_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { chooseFlowAction, enableAutosave, moreButton } from './flowActions'
import { grpcError } from './grpc'
import { expectFits } from './layout'
import { createTestTransport } from './transport'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const SAVE = '**/wormation.v1.FlowService/SaveFlow'
const suffix = () => Math.random().toString(36).slice(2, 8)

// The bootstrap tenant predates separate history limits and starts with the shared policy.
function legacyHistory(value: boolean) {
  const container = process.env.E2E_POSTGRES
  if (!container) throw new Error('Missing database container')
  execFileSync('docker', ['exec', container, 'psql', '-U', 'wormation', '-c',
    `INSERT INTO tenant_settings(tenant_id,legacy_history) SELECT id,${value} FROM tenants ON CONFLICT (tenant_id) DO UPDATE SET legacy_history=${value}`])
}
test.beforeAll(() => legacyHistory(false))
test.afterAll(() => legacyHistory(true))

async function setup(page: Page, baseURL: string | undefined, query = '') {
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const api = createClient(FlowService, transport)
  const { flow } = await api.saveFlow({ flow: {
    name: `Settings ${suffix()}`, nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' }],
  } }, auth)
  if (!flow) throw new Error('Missing flow')
  const id = flow.id
  await page.goto(`/flows/${id}${query}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByLabel('Flow name')).toHaveValue(flow.name)
  const dialog = page.getByRole('dialog', { name: 'Flow settings' })
  const button = (name: string) => dialog.getByRole('button', { name, exact: true })
  const open = async (tab?: string) => {
    await chooseFlowAction(page, 'Flow settings')
    if (tab) await dialog.getByRole('tab', { name: tab }).click()
  }
  const read = async () => {
    const { flow } = await api.getFlow({ id }, auth)
    if (!flow) throw new Error('Missing flow')
    return flow
  }
  const pick = async (combobox: string, option: string) => {
    await dialog.getByRole('combobox', { name: combobox, exact: true }).click()
    await page.getByRole('option', { name: option, exact: true }).click()
  }
  return { transport, auth, api, id, flow, dialog, button, open, read, pick }
}

test('saves settings from every section in one step without publishing', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { transport, api, auth, id, dialog, button, open, read, pick } = await setup(page, baseURL)
  const { flow: handler } = await api.saveFlow({ flow: {
    name: `Handler ${suffix()}`, nodes: [{ id: 'error', type: 'trigger.error', configJson: '{}' }],
  } }, auth)
  const { folder } = await api.saveFlowFolder({ name: `Folder ${suffix()}` }, auth)
  if (!handler || !folder) throw new Error('Missing fixtures')
  const versions = createClient(VersionService, transport)
  await versions.publishFlow({ flowId: id, expectedDraftVersion: 1n }, auth)
  await page.reload()

  // A clean dialog has nothing to save and closes without a question.
  await open()
  await expect(button('Save settings')).toBeDisabled()
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
  await expect(moreButton(page)).toBeFocused()

  await open()
  await pick('Folder', folder.name)
  await dialog.getByLabel('Find or enter a tag').fill('typed only')
  await expect(dialog.getByRole('status').filter({ hasText: 'Unsaved changes' })).toBeVisible()
  await dialog.getByRole('tab', { name: 'Runs' }).click()
  await expect(dialog.getByRole('tab', { name: 'General (edited)' })).toBeVisible()
  await dialog.getByLabel('Run timeout', { exact: true }).fill('90')
  await pick('Run timeout unit', 'Seconds')
  await dialog.getByLabel('Max concurrent runs').fill('4')
  await dialog.getByLabel('Run in order by').fill('body.customer_id')
  await dialog.getByRole('switch', { name: 'Run nodes in parallel' }).click()
  await pick('Error flow', handler.name)
  await dialog.getByRole('tab', { name: 'History' }).click()
  await pick('Keep node data for', 'Failed or cancelled runs')
  await button('Save settings').click()
  await expect(dialog).toBeHidden()
  await expect(page.getByText('Flow settings saved')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  const saved = await read()
  expect(saved).toMatchObject({
    folderId: folder.id, draftVersion: 2n, publishedVersion: 1n,
    settings: {
      tags: ['typed only'], timeoutMs: 90_000, maxConcurrentRuns: 4, admissionKeyPath: 'body.customer_id',
      parallelNodes: true, errorFlowId: handler.id, dataPolicy: DataPolicy.ON_ERROR,
    },
  })

  await page.reload()
  await open()
  await expect(dialog.getByRole('button', { name: 'Remove tag typed only' })).toBeVisible()
  await dialog.getByRole('tab', { name: 'Runs' }).click()
  await expect(dialog.getByLabel('Run timeout', { exact: true })).toHaveValue('90')
  await expect(dialog.getByRole('combobox', { name: 'Run timeout unit' })).toHaveText('Seconds')

  // Ctrl/⌘+S includes the canvas and says so first.
  await button('Cancel').click()
  await page.getByLabel('Flow name').fill('Renamed on the canvas')
  await open('Runs')
  await dialog.getByLabel('Max concurrent runs').fill('5')
  await expect(dialog.getByText('Also saves your canvas changes.')).toBeVisible()
  await page.keyboard.press('ControlOrMeta+s')
  await expect(dialog).toBeHidden()
  expect(await read()).toMatchObject({ name: 'Renamed on the canvas', draftVersion: 3n, publishedVersion: 1n, settings: { maxConcurrentRuns: 5 } })

  // Autosave does not race with the dialog.
  await enableAutosave(page)
  await open('Runs')
  await dialog.getByLabel('Max concurrent runs').fill('6')
  await button('Save settings').click()
  await expect(dialog).toBeHidden()
  expect(await read()).toMatchObject({ draftVersion: 4n, settings: { maxConcurrentRuns: 6 } })
})

test('asks before losing edits and validates before sending', async ({ page, baseURL }) => {
  const { flow, dialog, button, open, read } = await setup(page, baseURL)
  await page.goto(`/flows?view=flat&q=${encodeURIComponent(flow.name)}`)
  await page.getByRole('link', { name: flow.name, exact: true }).click()
  await expect(page.getByLabel('Flow name')).toHaveValue(flow.name)
  const ask = page.getByRole('alertdialog', { name: 'Discard changes?' })
  await open('Runs')
  const limit = dialog.getByLabel('Max concurrent runs')
  await limit.fill('3')
  for (const leave of [
    () => page.keyboard.press('Escape'),
    () => dialog.getByRole('button', { name: 'Close', exact: true }).click(),
    () => page.mouse.click(5, 300),
    () => page.evaluate(() => history.back()),
  ]) {
    await leave()
    await expect(ask).toBeVisible()
    await ask.getByRole('button', { name: 'Cancel' }).click()
    await expect(ask).toBeHidden()
    await expect(limit).toHaveValue('3')
  }
  await page.keyboard.press('Escape')
  await ask.getByRole('button', { name: 'Discard' }).click()
  await expect(dialog).toBeHidden()

  // An open popover closes first, then the icon subview, and nothing is lost.
  await open()
  await dialog.locator('#flow-timezone').click()
  await expect(page.getByLabel('Search time zones')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByLabel('Search time zones')).toBeHidden()
  await dialog.getByLabel('Find or enter a tag').fill('kept')
  await button('Change icon').click()
  await page.keyboard.press('Escape')
  await expect(button('Change icon')).toBeFocused()
  await expect(dialog.getByLabel('Find or enter a tag')).toHaveValue('kept')

  let saves = 0
  await page.route(SAVE, (route) => { saves++; return route.continue() })
  await dialog.getByRole('tab', { name: 'Runs' }).click()
  for (const [label, wrong, right] of [
    ['Run timeout', '1441', '1440'], ['Max concurrent runs', '10001', '10000'], ['Run in order by', 'body..id', 'body.id'],
  ] as const) {
    const field = dialog.getByLabel(label, { exact: true })
    await field.fill(wrong)
    await dialog.getByRole('tab', { name: 'History' }).click()
    await button('Save settings').click()
    await expect(field).toBeFocused()
    await expect(field).toHaveAttribute('aria-invalid', 'true')
    await expect(dialog.getByRole('alert')).toHaveCount(1)
    await field.fill(right)
  }
  expect(saves).toBe(0)
  await button('Save settings').click()
  await expect(dialog).toBeHidden()
  expect((await read()).settings).toMatchObject({ timeoutMs: 86_400_000, maxConcurrentRuns: 10_000, admissionKeyPath: 'body.id', tags: ['kept'] })
  await open('Runs')
  await expect(dialog.getByLabel('Run timeout', { exact: true })).toHaveValue('24')
  await button('Cancel').click()
})

test('recovers from failed, blocked and uncertain saves', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { api, auth, id, dialog, button, open, read, pick } = await setup(page, baseURL)
  const { folder } = await api.saveFlowFolder({ name: `Folder ${suffix()}` }, auth)
  if (!folder) throw new Error('Missing folder')
  await page.reload()

  let moves = 0
  await page.route('**/wormation.v1.FlowService/MoveFlow', (route) => { moves++; return moves === 1 ? route.abort() : route.continue() })
  await page.route('**/wormation.v1.FlowService/UpdateFlowIcon', (route) => route.abort())
  await open()
  await pick('Folder', folder.name)
  await button('Change icon').click()
  await dialog.getByLabel('Search flow icons').fill('antenna')
  await dialog.getByRole('radio', { name: 'Antenna', exact: true }).check()
  await button('Back').click()
  await dialog.getByRole('tab', { name: 'Runs' }).click()
  await dialog.getByLabel('Max concurrent runs').fill('7')
  const alert = dialog.getByRole('alert')
  await button('Save settings').click()
  await expect(alert).toContainText('Could not move the flow')
  await button('Save settings').click()
  await expect(alert).toContainText('Folder saved. Could not update the flow icon')
  await page.unroute('**/wormation.v1.FlowService/UpdateFlowIcon')

  // The server rejects the canvas. Folder and icon are stored, the draft is not.
  await page.route(SAVE, (route) => grpcError(route, Code.InvalidArgument, 'node `start` is not valid'))
  await button('Save settings').click()
  await expect(alert).toContainText('Folder and Icon saved. Could not save the settings')
  await expect(alert).toContainText('node `start` is not valid')
  expect(moves).toBe(2)
  await button('Keep in draft').click()
  await expect(dialog).toBeHidden()
  await expect(page.getByRole('button', { name: 'Save draft*', exact: true })).toBeVisible()
  expect(await read()).toMatchObject({ folderId: folder.id, icon: 'antenna', draftVersion: 1n })
  await page.unroute(SAVE)
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect.poll(async () => (await read()).settings?.maxConcurrentRuns).toBe(7)

  // Cancelling after a failure restores the canvas settings.
  await page.route(SAVE, (route) => grpcError(route, Code.InvalidArgument, 'rejected'))
  await open('Runs')
  await dialog.getByLabel('Max concurrent runs').fill('8')
  await button('Save settings').click()
  await expect(alert).toContainText('rejected')
  await button('Cancel').click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.unroute(SAVE)

  // The write reaches the server but its response is lost.
  let writes = 0
  await page.route(SAVE, async (route) => { writes++; await route.fetch(); await route.abort() })
  await open('Runs')
  await dialog.getByLabel('Max concurrent runs').fill('9')
  await button('Save settings').click()
  await expect(dialog).toBeHidden({ timeout: 15_000 })
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  expect(writes).toBe(1)
  expect(await read()).toMatchObject({ draftVersion: 3n, settings: { maxConcurrentRuns: 9 } })
  await page.unroute(SAVE)

  // The write never reached the server.
  await page.route(SAVE, (route) => route.abort())
  await open('Runs')
  await dialog.getByLabel('Max concurrent runs').fill('10')
  await button('Save settings').click()
  await expect(alert).toContainText('The draft was not saved. Try again.')
  await page.unroute(SAVE)

  // Someone else saves a newer draft: never overwrite it.
  const { flow: current } = await api.getFlow({ id }, auth)
  if (!current) throw new Error('Missing flow')
  current.name = 'Newer draft'
  await api.saveFlow({ flow: current, expectedDraftVersion: current.draftVersion }, auth)
  await expect(page.getByText('Draft v4 saved')).toBeVisible()
  await button('Save settings').click()
  await expect(alert).toContainText('A newer draft exists.')
  await button('Keep in draft').click()
  await page.getByRole('button', { name: 'Compare', exact: true }).click()
  await expect(page.getByText('Flow settings differ')).toBeVisible()
  await page.getByRole('button', { name: 'Keep editing' }).click()
  expect((await read()).name).toBe('Newer draft')

  // Losing access closes the dialog and clears the draft.
  await page.getByRole('button', { name: 'Reload latest', exact: true }).click()
  await page.getByRole('button', { name: 'Discard and reload' }).click()
  await expect(page.getByLabel('Flow name')).toHaveValue('Newer draft')
  await page.route(SAVE, (route) => grpcError(route, Code.PermissionDenied, 'denied'))
  await open('Runs')
  await dialog.getByLabel('Max concurrent runs').fill('11')
  await button('Save settings').click()
  await expect(page.getByText('Draft access ended.')).toBeVisible()
  await expect(dialog).toBeHidden()
})

test('edits history limits separately and handles conflicts and legacy policies', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { transport, auth, id, dialog, button, open, read, pick } = await setup(page, baseURL, '?retention=1')
  const versions = createClient(VersionService, transport)
  const policy = async () => (await versions.getRetention({ flowId: id }, auth)).policy
  await expect(dialog.getByRole('heading', { name: 'History limits' })).toBeVisible()
  await expect(button('Review changes')).toBeDisabled()
  await pick('Successful runs: days', 'Custom')
  await dialog.getByLabel('Successful runs: number of days').fill('3')
  await pick('Saved revisions: revisions', 'No limit')

  // Back asks before it drops limit edits.
  await button('Back').click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click()
  await expect(dialog.getByLabel('Successful runs: number of days')).toHaveValue('3')
  await button('Review changes').click()
  const review = dialog.getByRole('group', { name: 'Confirm history limits' })
  await expect(review).toContainText('→ 3 days')
  await expect(review).toContainText('permanently delete')
  await page.keyboard.press('Escape')
  await expect(review).toBeHidden()
  await button('Review changes').click()
  await button('Save limits').click()
  await expect(dialog.getByText('History limits saved.')).toBeVisible()
  expect((await policy())?.overrides).toEqual({ successDays: '3', revisions: 'unlimited' })
  expect((await read()).draftVersion).toBe(1n)

  // A concurrent change is reported, then reloaded.
  await button('Edit limits').click()
  await pick('Successful runs: days', 'Custom')
  await dialog.getByLabel('Successful runs: number of days').fill('4')
  const now = await policy()
  await versions.updateRetention({ flowId: id, changes: { failureDays: '9' }, revision: now?.revision }, auth)
  await button('Review changes').click()
  await button('Save limits').click()
  await expect(dialog.getByRole('alert')).toBeVisible()
  await expect(dialog.getByLabel('Successful runs: number of days')).toHaveValue('4')
  await button('Reload settings').click()
  await expect(dialog.getByLabel('Failed or cancelled runs: number of days')).toHaveValue('9')
  await dialog.getByRole('combobox', { name: 'Failed or cancelled runs: days' }).click()
  await page.getByRole('option', { name: /^Default/ }).click()
  await button('Review changes').click()
  await expect(review).toContainText('(tenant default)')
  await button('Save limits').click()
  await expect(dialog.getByText('History limits saved.')).toBeVisible()
  expect((await policy())?.overrides).toEqual({ successDays: '3', revisions: 'unlimited' })
  await button('Cancel').click()

  // Until a tenant adopts separate limits, a flow only shows the shared policy.
  legacyHistory(true)
  try {
    await open('History')
    await expect(dialog.getByText(/Current policy: .* across all outcomes/)).toBeVisible()
    await expect(button('Edit limits')).toHaveCount(0)
    await button('Cancel').click()
  } finally {
    legacyHistory(false)
  }
})

test('limits what package members and read-only views show', async ({ page, baseURL }) => {
  const { transport, auth, api, id, dialog, button, open } = await setup(page, baseURL)
  const packages = createClient(FlowPackageService, transport)
  const packageName = `smoke/settings-${suffix()}`
  await packages.savePackageDraft({ packageName, manifest: { title: 'Settings' } }, auth)
  const { flow: member } = await api.saveFlow({ flow: {
    name: 'Member', nodes: [{ id: 'start', type: 'trigger.subflow', configJson: '{}' }],
  } }, auth)
  if (!member) throw new Error('Missing member')
  const { draft } = await packages.getPackageDraft({ packageName }, auth)
  const added = await packages.addPackageMembers({ packageName, copyFlowIds: [member.id], expectedRevision: draft?.revision }, auth)
  const copy = added.draft?.members[0]?.id ?? ''
  await page.goto(`/flows/${copy}`)
  await open()
  await expect(dialog.getByLabel('Find or enter a tag')).toBeVisible()
  for (const name of ['Change icon', 'Archive flow']) await expect(button(name)).toHaveCount(0)
  await expect(dialog.getByRole('combobox', { name: 'Folder' })).toHaveCount(0)
  await dialog.getByRole('tab', { name: 'Runs' }).click()
  await expect(dialog.getByLabel('Run timeout', { exact: true })).toBeVisible()
  for (const name of ['Environment', 'Run in order by', 'Error flow']) await expect(dialog.getByLabel(name, { exact: true })).toHaveCount(0)
  await expect(button('Variables')).toHaveCount(0)
  await dialog.getByRole('tab', { name: 'History' }).click()
  await expect(dialog.getByText('Keep node data for')).toBeVisible()
  await expect(dialog.getByText('History limits')).toHaveCount(0)
  await button('Cancel').click()

  await api.archiveFlow({ id }, auth)
  await page.goto(`/flows/${id}?retention=1`)
  await expect(dialog.getByText(/Tenant default|Flow default/)).toBeVisible()
  await expect(dialog.getByText('Successful runs')).toBeVisible()
  await expect(button('Save settings')).toHaveCount(0)
  await expect(button('Edit limits')).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Close', exact: true }).first().click()
  await expect(dialog).toBeHidden()
})

const scrollable = '[data-tag-list], fieldset:has([aria-label="Search flow icons"]) .overflow-y-auto'

test('keeps Save in view in every section', async ({ page, baseURL }) => {
  test.setTimeout(120_000)
  const { transport, auth, api, id, read, dialog, button, open } = await setup(page, baseURL)
  const current = await read()
  if (!current.settings) throw new Error('Missing settings')
  current.settings.tags = Array.from({ length: 20 }, (_, i) => `a rather long tag for the flow ${i}`)
  await api.saveFlow({ flow: current, expectedDraftVersion: 1n }, auth)
  await page.goto(`/flows/${id}`)
  for (const size of [{ width: 1280, height: 720 }, { width: 1024, height: 600 }]) {
    await page.setViewportSize(size)
    await open()
    await expectFits(dialog, scrollable)
    await button('Change icon').click()
    await expect(dialog.getByLabel('Search flow icons')).toBeVisible()
    await expect(dialog.getByRole('radio').first()).toBeVisible()
    await expectFits(dialog, scrollable)
    await button('Back').click()
    for (const tab of ['Runs', 'History']) {
      await dialog.getByRole('tab', { name: tab }).click()
      await expectFits(dialog, scrollable)
    }
    await button('Edit limits').click()
    for (const row of ['Successful runs: days', 'Successful runs: runs', 'Failed or cancelled runs: days', 'Failed or cancelled runs: runs', 'Saved revisions: revisions', 'Snapshot storage: MB']) {
      await dialog.getByRole('combobox', { name: row }).click()
      await page.getByRole('option', { name: 'Custom' }).click()
      await dialog.getByLabel(row.replace(': ', ': number of ')).fill('12')
    }
    await expectFits(dialog, scrollable)
    await button('Review changes').click()
    await expectFits(dialog, scrollable)
    await button('Back').click()
    await button('Back').click()
    await page.getByRole('alertdialog').getByRole('button', { name: 'Discard' }).click()
    await dialog.getByRole('tab', { name: 'Runs' }).click()
    for (const label of ['Run timeout', 'Max concurrent runs', 'Run in order by']) await dialog.getByLabel(label, { exact: true }).fill('x x')
    await button('Save settings').click()
    await expect(dialog.getByRole('alert')).toHaveCount(3)
    await expectFits(dialog, scrollable)
    await button('Cancel').click()
  }

  // A phone, and 1280×720 at 200% zoom: only the body scrolls.
  for (const size of [{ width: 375, height: 667 }, { width: 640, height: 360 }]) {
    await page.setViewportSize(size)
    await chooseFlowAction(page, 'Flow settings')
    for (const name of ['General', 'Runs', 'History']) {
      if (size.width < 640) {
        await dialog.getByRole('combobox', { name: 'Settings section' }).click()
        await page.getByRole('option', { name }).click()
      } else await dialog.getByRole('tab', { name }).click()
      await expect(button('Save settings')).toBeInViewport({ ratio: 1 })
      await expectFits(dialog, `[data-settings-body], ${scrollable}`)
      const body = dialog.locator('[data-settings-body]')
      expect(await body.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true)
      await body.locator('button, input').last().scrollIntoViewIfNeeded()
      await expect(button('Save settings')).toBeInViewport({ ratio: 1 })
    }
    await button('Cancel').click()
  }

  // Keyboard only, with visible focus in light, dark and a custom theme.
  await page.setViewportSize({ width: 1280, height: 720 })
  const system = createClient(SystemService, transport)
  const { scheme } = await system.createCustomColorScheme({
    name: `Settings ${suffix()}`, mode: ColorSchemeMode.DARK, tokens: { ...presets['default-dark'], ring: '#ffac61' },
  }, auth)
  if (!scheme) throw new Error('Missing custom color scheme')
  for (const [index, theme] of (['light', 'dark', 'custom'] as const).entries()) {
    await page.emulateMedia({ colorScheme: theme === 'light' ? 'light' : 'dark' })
    if (theme === 'custom') {
      await page.evaluate((id) => localStorage.setItem('rustmation.appearance', JSON.stringify({ mode: 'dark', darkScheme: `custom-${id}` })), scheme.id)
      await page.reload()
    }
    await expect(page.getByLabel('Flow name')).not.toHaveValue('')
    const opener = moreButton(page)
    await opener.focus()
    await page.keyboard.press('Enter')
    await page.getByRole('menuitem', { name: 'Flow settings' }).press('Enter')
    await expect(dialog.getByRole('tab', { name: 'General' })).toBeFocused()
    await page.keyboard.press('ArrowDown')
    const runs = dialog.getByRole('tab', { name: 'Runs' })
    await expect(runs).toBeFocused()
    await expect(runs).toHaveAttribute('aria-selected', 'true')
    expect(await runs.evaluate((element) => getComputedStyle(element).boxShadow)).not.toBe('none')
    await expect(dialog.getByRole('tabpanel', { name: 'Runs' })).toBeVisible()
    await dialog.getByLabel('Max concurrent runs').focus()
    await page.keyboard.type('1')
    await page.keyboard.press('ControlOrMeta+a')
    await page.keyboard.type(String(index + 1))
    await page.keyboard.press('ControlOrMeta+s')
    await expect(dialog).toBeHidden()
    await expect(opener).toBeFocused()
    expect((await read()).settings?.maxConcurrentRuns).toBe(index + 1)
  }
  await system.deleteCustomColorScheme({ id: scheme.id }, auth)
})
