import { readFile } from 'node:fs/promises'
import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'

import { presets } from '../src/appearance/presets'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowPackageService } from '../src/gen/wormation/v1/flow_package_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { ColorSchemeMode, SystemService } from '../src/gen/wormation/v1/system_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { chooseFlowAction, enableAutosave, moreButton } from './flowActions'
import { createTestTransport } from './transport'

const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const suffix = () => Math.random().toString(36).slice(2, 8)
const EDITOR = ['Run input…', 'Search canvas', 'Version history', 'Flow settings', 'Export JSON']

async function connect(baseURL: string | undefined) {
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(admin)
  return { transport, auth: { headers: { Authorization: `Bearer ${token}` } }, api: createClient(FlowService, transport) }
}

async function signIn(page: Page, path: string, account = admin) {
  await page.goto(path)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
}

async function expectActions(page: Page, names: string[], autosave: boolean) {
  await expect(page.getByLabel('Flow name')).not.toHaveValue('')
  await moreButton(page).click()
  await expect(page.getByRole('menuitem')).toHaveCount(names.length)
  for (const name of names) await expect(page.getByRole('menuitem', { name, exact: true })).toBeEnabled()
  await expect(page.getByRole('menuitemcheckbox', { name: 'Autosave draft' })).toHaveCount(autosave ? 1 : 0)
  await page.keyboard.press('Escape')
}

async function download(page: Page, action: () => Promise<void>) {
  const pending = page.waitForEvent('download')
  await action()
  const file = await pending
  return { name: file.suggestedFilename(), text: await readFile(await file.path(), 'utf8') }
}

test('moves secondary actions into one keyboard-friendly menu', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { transport, auth, api } = await connect(baseURL)
  const { flow } = await api.saveFlow({ flow: { name: `Toolbar ${suffix()}`, nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' }] } }, auth)
  if (!flow) throw new Error('Missing flow')
  await signIn(page, `/flows/${flow.id}`)
  const more = moreButton(page)
  const toolbar = more.locator('../..')
  await expect(page.getByRole('button', { name: 'Execute', exact: true })).toBeEnabled()
  const iconOnly = await toolbar.getByRole('button').evaluateAll((buttons) =>
    buttons.filter((button) => !button.textContent?.trim()).map((button) => button.getAttribute('aria-label')))
  expect(iconOnly).toEqual(['Undo', 'Redo', 'Executions', 'More flow actions'])
  await expectActions(page, EDITOR, true)

  // Each dialog opens after the menu closes and hands focus back to the button.
  for (const [item, dialog] of [
    ['Run input…', 'Run input'], ['Search canvas', 'Search canvas'], ['Version history', 'Version history'], ['Flow settings', 'Flow settings'],
  ] as const) {
    await chooseFlowAction(page, item)
    await expect(page.getByRole('dialog', { name: dialog })).toBeVisible()
    await expect(page.getByRole('menu')).toHaveCount(0)
    await page.keyboard.press('Escape')
    await expect(page.getByRole('dialog', { name: dialog })).toHaveCount(0)
    await expect(more).toBeFocused()
  }

  // Shortcuts are off while the menu is open.
  await page.getByLabel('Flow name').fill('Renamed')
  let writes = 0
  for (const method of ['FlowService/SaveFlow', 'RunService/StartRun']) {
    await page.route(`**/wormation.v1.${method}`, (route) => { writes++; return route.continue() })
  }
  await more.focus()
  await page.keyboard.press('Enter')
  const first = page.getByRole('menuitem', { name: 'Run input…' })
  await expect(first).toBeFocused()
  await page.keyboard.press('ControlOrMeta+s')
  await page.keyboard.press('ControlOrMeta+Enter')
  await expect(first).toBeFocused()
  await page.keyboard.press('ArrowDown')
  const search = page.getByRole('menuitem', { name: 'Search canvas' })
  await expect(search).toBeFocused()
  await expect(search).toContainText('Ctrl/⌘+Shift+F')
  await page.keyboard.press('Escape')
  await expect(more).toBeFocused()
  expect(writes).toBe(0)
  await page.keyboard.press('ControlOrMeta+s')
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  expect(writes).toBe(1)

  // Autosave keeps the menu open, survives a reload and writes a revision.
  await more.click()
  const autosave = page.getByRole('menuitemcheckbox', { name: 'Autosave draft' })
  await expect(autosave).toHaveAccessibleDescription(/Publishing stays manual/)
  await autosave.click()
  await expect(autosave).toBeChecked()
  await page.keyboard.press('Escape')
  await page.reload()
  await expect(page.getByText('Autosave on', { exact: true })).toBeVisible()
  await more.click()
  await expect(autosave).toBeChecked()
  await page.keyboard.press('Escape')
  await page.getByLabel('Flow name').fill('Autosaved name')
  await expect.poll(async () => (await api.getFlow({ id: flow.id }, auth)).flow?.name, { timeout: 15_000 }).toBe('Autosaved name')
  const { versions } = await createClient(VersionService, transport).listVersions({ flowId: flow.id }, auth)
  expect(versions[0]?.message).toBe('Autosave')
  await enableAutosave(page)
  await expect(page.getByText('Autosave on', { exact: true })).toHaveCount(0)

  // The Quick menu offers the same actions.
  await page.getByRole('button', { name: 'Quick menu', exact: true }).click()
  const quick = page.getByRole('dialog', { name: 'Quick menu' }).getByRole('group', { name: 'Flow editor actions' })
  for (const name of ['Run input', 'Version history', 'Flow settings', 'Executions', 'Export JSON']) {
    await expect(quick.getByRole('option', { name, exact: true })).toHaveCount(1)
  }
  await quick.getByRole('option', { name: 'Executions', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Executions' })).toBeVisible()
  await page.keyboard.press('Escape')
  // The drawer returns focus after its closing animation.
  await expect(page.getByRole('dialog', { name: 'Executions' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Quick menu', exact: true })).toBeFocused()

  const system = createClient(SystemService, transport)
  const { scheme } = await system.createCustomColorScheme({
    name: `Toolbar ${suffix()}`, mode: ColorSchemeMode.DARK, tokens: { ...presets['default-dark'], ring: '#ffac61' },
  }, auth)
  if (!scheme) throw new Error('Missing custom color scheme')
  // The last size is 1280×720 at 200% zoom.
  for (const [theme, size] of [
    ['light', { width: 375, height: 667 }], ['dark', { width: 1024, height: 600 }], ['custom', { width: 640, height: 360 }],
  ] as const) {
    await page.emulateMedia({ colorScheme: theme === 'light' ? 'light' : 'dark' })
    if (theme === 'custom') {
      await page.evaluate((id) => localStorage.setItem('rustmation.appearance', JSON.stringify({ mode: 'dark', darkScheme: `custom-${id}` })), scheme.id)
      await page.reload()
    }
    await page.setViewportSize(size)
    await expect(page.getByLabel('Flow name')).not.toHaveValue('')
    await expect(more).toBeInViewport({ ratio: 1 })
    expect((await toolbar.boundingBox())?.height).toBe(44)
    await more.focus()
    await page.keyboard.press('Enter')
    for (const name of EDITOR) {
      await expect(page.getByRole('menuitem', { name, exact: true })).toBeFocused()
      await expect(page.getByRole('menuitem', { name, exact: true })).toBeInViewport({ ratio: 1 })
      expect(await page.getByRole('menuitem', { name, exact: true }).evaluate((item) =>
        getComputedStyle(item).backgroundColor !== getComputedStyle(item.parentElement ?? item).backgroundColor)).toBe(true)
      await page.keyboard.press('ArrowDown')
    }
    await expect(autosave).toBeFocused()
    await expect(autosave).toBeInViewport({ ratio: 1 })
    await page.keyboard.press('Escape')
    await expect(more).toBeFocused()
  }
  await system.deleteCustomColorScheme({ id: scheme.id }, auth)
})

test('exports the canvas and imports it again', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { auth, api } = await connect(baseURL)
  const { flow: handler } = await api.saveFlow({ flow: { name: `Handler ${suffix()}`, nodes: [{ id: 'error', type: 'trigger.error', configJson: '{}' }] } }, auth)
  const { folder } = await api.saveFlowFolder({ name: `Exports ${suffix()}` }, auth)
  if (!handler || !folder) throw new Error('Missing fixtures')
  const name = `Größe & Preis ${suffix()}`
  const { flow } = await api.saveFlow({ folderId: folder.id, flow: {
    name, settings: { errorFlowId: handler.id, tags: ['b', 'a'], timeoutMs: 1500 },
    nodes: [
      { id: 'hook', type: 'trigger.webhook', configJson: '{ "path": "export-' + suffix() + '",  "method": "POST" }' },
      { id: 'set', type: 'core.set', configJson: '{"fields":{"b":1,"a":"{{ $json.id }}"}}', x: 300.5, y: 20 },
      { id: 'request', type: 'core.http', configJson: '{"url":"https://example.test","credential":"11111111-0000-4000-8000-000000000001"}', x: 600 },
    ],
    edges: [{ from: 'hook', to: 'set' }, { from: 'set', to: 'request' }],
  } }, auth)
  if (!flow) throw new Error('Missing flow')
  await signIn(page, `/flows/${flow.id}`)
  await expect(page.getByLabel('Flow name')).toHaveValue(name)
  const exportJson = () => download(page, () => chooseFlowAction(page, 'Export JSON'))

  const clean = await exportJson()
  await expect(page.getByText('Exported with unsaved changes')).toHaveCount(0)
  expect(clean.name).toBe(`${name.replace(/[^a-z0-9._-]+/gi, '-')}.json`)
  await page.goto(`/flows?view=flat&q=${encodeURIComponent(name)}`)
  await page.getByRole('row').filter({ hasText: name }).getByRole('button', { name: /^Actions for/ }).click()
  const listed = await download(page, () => page.getByRole('menuitem', { name: 'Export JSON' }).click())
  expect(listed).toEqual(clean)

  await page.goto(`/flows/${flow.id}`)
  await expect(page.getByLabel('Flow name')).toHaveValue(name)
  await page.getByLabel('Flow name').fill('Edited / name?')
  // A failure leaves the canvas alone.
  await page.evaluate(() => {
    const original = URL.createObjectURL
    URL.createObjectURL = () => { URL.createObjectURL = original; throw new Error('Blocked') }
  })
  await chooseFlowAction(page, 'Export JSON')
  await expect(page.getByRole('heading', { name: 'Could not export the flow' })).toBeVisible()

  // A newer draft pauses saving, not exporting.
  const { flow: current } = await api.getFlow({ id: flow.id }, auth)
  if (!current) throw new Error('Missing flow')
  current.name = 'Someone else'
  await api.saveFlow({ flow: current, expectedDraftVersion: current.draftVersion }, auth)
  await expect(page.getByText('Draft v2 saved')).toBeVisible()
  const edited = await exportJson()
  await expect(page.getByText('Exported with unsaved changes')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save draft*', exact: true })).toBeVisible()
  expect((await api.getFlow({ id: flow.id }, auth)).flow?.draftVersion).toBe(2n)
  expect(edited.name).toBe('Edited-name-.json')
  const file = JSON.parse(edited.text)
  expect(file).toEqual({ ...JSON.parse(clean.text), name: 'Edited / name?' })
  expect(Object.keys(file).sort()).toEqual(['edges', 'name', 'nodes', 'settings'])
  expect(file.settings).toMatchObject({ tags: ['a', 'b'], timeoutMs: 1500 })
  expect(file.settings).not.toHaveProperty('errorFlowId')
  expect(edited.text).toContain('11111111-0000-4000-8000-000000000001')

  page.once('dialog', (dialog) => dialog.accept())
  await page.goto('/flows?view=flat')
  await page.locator('input[type="file"]').setInputFiles({ name: edited.name, mimeType: 'application/json', buffer: Buffer.from(edited.text) })
  await expect(page.getByLabel('Flow name')).toHaveValue('Edited / name?')
  const id = new URL(page.url()).pathname.split('/').at(-1)
  const { flow: imported } = await api.getFlow({ id }, auth)
  expect(imported).toMatchObject({ enabled: false, folderId: '', publishedVersion: 0n })
  expect((await exportJson()).text).toBe(edited.text)

  await page.getByLabel('Flow name').fill('')
  await expect(page.getByLabel('Flow name')).toHaveValue('')
  expect((await exportJson()).name).toBe('flow.json')
})

test('shows only the actions a role and view allow', async ({ page, browser, baseURL }) => {
  test.setTimeout(90_000)
  const { transport, auth, api } = await connect(baseURL)
  const { flow } = await api.saveFlow({ flow: { name: `Roles ${suffix()}`, nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' }] } }, auth)
  if (!flow) throw new Error('Missing flow')
  const team = createClient(TeamService, transport)
  for (const role of ['viewer', 'operator']) {
    const account = { email: `toolbar-${role}-${suffix()}@example.test`, password: 'toolbar-smoke-password' }
    const { token } = await team.invite({ email: account.email, role }, auth)
    await team.redeemInvitation({ token, displayName: role, password: account.password })
    const other = await browser.newPage({ baseURL })
    await signIn(other, `/flows/${flow.id}`, account)
    await expectActions(other, ['Search canvas', 'Version history', 'View retention and time zone', 'Export JSON'], false)
    expect((await download(other, () => chooseFlowAction(other, 'Export JSON'))).text).toContain(flow.name)
    await expect(other.getByRole('button', { name: 'Executions', exact: true })).toHaveCount(role === 'operator' ? 1 : 0)
    await other.close()
  }

  const runs = createClient(RunService, transport)
  const { runId } = await runs.startRun({ flowId: flow.id, draft: flow }, auth)
  await expect.poll(async () => (await runs.getRun({ runId }, auth)).state?.run?.status).toBe('succeeded')
  await signIn(page, `/flows/${flow.id}?run=${runId}`)
  await expect(page.getByText('Viewing a past execution (read-only).')).toBeVisible()
  await expectActions(page, ['Search canvas', 'View retention and time zone'], false)

  const packages = createClient(FlowPackageService, transport)
  const packageName = `smoke/toolbar-${suffix()}`
  await packages.savePackageDraft({ packageName, manifest: { title: 'Toolbar' } }, auth)
  const { flow: source } = await api.saveFlow({ flow: { name: 'Member', nodes: [{ id: 'start', type: 'trigger.subflow', configJson: '{}' }] } }, auth)
  const { draft } = await packages.getPackageDraft({ packageName }, auth)
  const added = await packages.addPackageMembers({ packageName, copyFlowIds: [source?.id ?? ''], expectedRevision: draft?.revision }, auth)
  await page.goto(`/flows/${added.draft?.members[0]?.id}`)
  await expect(page.getByText('Package draft:')).toBeVisible()
  await expectActions(page, ['Search canvas', 'Version history', 'Flow settings'], true)

  await api.archiveFlow({ id: flow.id }, auth)
  await page.goto(`/flows/${flow.id}`)
  await expect(page.getByText('This flow is archived.')).toBeVisible()
  await expectActions(page, ['Search canvas', 'Version history', 'View retention and time zone', 'Export JSON'], false)
})
