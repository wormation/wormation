import { Code, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test, type Page } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { SearchKind, SearchService } from '../src/gen/wormation/v1/search_pb'
import { TableService } from '../src/gen/wormation/v1/table_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { releaseTestTenants } from './tenant-fixture'

releaseTestTenants('quick-switch-workspace')

const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const menu = (page: Page) => page.getByRole('dialog', { name: 'Quick menu' })
const open = (page: Page) => page.getByRole('button', { name: 'Quick menu', exact: true }).click()
const query = (page: Page) => menu(page).getByRole('combobox', { name: 'Find actions or resources' })
const choose = (page: Page, name: string) => menu(page).getByRole('option', { name, exact: true }).click()

async function signIn(page: Page, path: string, account = admin) {
  await page.goto(path)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
}

async function clients(baseUrl: string) {
  const transport = createTestTransport(baseUrl)
  const auth = createClient(AuthService, transport)
  const { token, user } = await auth.login(admin)
  if (!user || !token) throw new Error('Missing test session')
  return {
    auth, user,
    credentials: createClient(CredentialService, transport),
    flows: createClient(FlowService, transport),
    runs: createClient(RunService, transport),
    tables: createClient(TableService, transport),
    team: createClient(TeamService, transport),
    search: createClient(SearchService, transport),
    options: { headers: { authorization: `Bearer ${token}` } },
  }
}

test('quick menu switches context and invokes the current page controls', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Missing test base URL')
  const { flows, options } = await clients(baseURL)
  const { folder } = await flows.saveFlowFolder({ name: 'Quick menu filing' }, options)
  if (!folder) throw new Error('Missing test folder')
  const { flow } = await flows.createFlow({ name: 'Quick menu Invoice', folderId: folder.id }, options)
  if (!flow) throw new Error('Missing test flow')
  let searchRequests = 0
  await page.route('**/wormation.v1.SearchService/SearchTenant', async (route) => {
    searchRequests++
    await route.continue()
  })

  await page.setViewportSize({ width: 420, height: 800 })
  await signIn(page, `/flows?folder=${folder.id}`)
  const trigger = page.getByRole('button', { name: 'Quick menu', exact: true })
  await open(page)
  await expect(query(page)).toBeFocused()
  await expect(menu(page).getByRole('group', { name: 'Flow list actions' })).toBeVisible()
  await expect(menu(page).getByRole('option', { name: 'New flow', exact: true })).toBeVisible()
  await expect(menu(page).getByRole('option', { name: 'Move selected flows' })).toHaveCount(0)
  await query(page).press('ArrowDown')
  await expect(menu(page).getByRole('option', { name: 'New flow', exact: true })).toHaveAttribute('aria-selected', 'true')
  await page.keyboard.press('Escape')
  await expect(trigger).toBeFocused()
  expect(searchRequests).toBe(0)

  await page.getByRole('checkbox', { name: `Select flow ${flow.name}` }).check()
  await open(page)
  await choose(page, 'Move selected flows')
  const move = page.getByRole('dialog', { name: 'Move selected flows' })
  await expect(move).toBeVisible()
  await expect(move).toContainText('Choose a destination for 1 flow.')
  await move.getByRole('button', { name: 'Cancel' }).click()

  await page.setViewportSize({ width: 1280, height: 850 })
  await open(page)
  await menu(page).evaluate(async (dialog) => {
    await Promise.all(dialog.getAnimations().map((animation) => animation.finished))
  })
  const menuBounds = await menu(page).boundingBox()
  const searchBounds = await query(page).boundingBox()
  await query(page).fill('quick menu invoice')
  const result = menu(page).getByRole('group', { name: 'Flows', exact: true }).getByRole('option', { name: /Quick menu Invoice/ })
  await expect(result).toBeVisible()
  await expect(result).toContainText(folder.name)
  await expect(result.locator('svg.lucide-workflow[aria-hidden="true"]')).toBeVisible()
  expect(await menu(page).boundingBox()).toEqual(menuBounds)
  expect(await query(page).boundingBox()).toEqual(searchBounds)
  await query(page).fill('definitely no quick menu match')
  await expect(menu(page).getByRole('status')).toHaveText('No matching resources.')
  expect(await menu(page).boundingBox()).toEqual(menuBounds)
  expect(await query(page).boundingBox()).toEqual(searchBounds)
  await query(page).fill('quick menu invoice')
  await expect(result).toBeVisible()
  await query(page).press('Enter')
  await expect(page).toHaveURL(new RegExp(`/flows/${flow.id}$`))
  const name = page.getByRole('textbox', { name: 'Flow name' })
  await expect(name).toHaveValue(flow.name)

  await page.keyboard.press('Control+k')
  await expect(menu(page).getByRole('group', { name: 'Flow editor actions' })).toBeVisible()
  await expect(menu(page).getByRole('option', { name: 'Save draft', exact: true })).toHaveCount(0)
  await expect(menu(page).getByRole('option', { name: 'New flow', exact: true })).toHaveCount(0)
  await choose(page, 'Search canvas')
  await expect(page.getByRole('dialog', { name: 'Search canvas' })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog', { name: 'Search canvas' })).toBeHidden()
  await trigger.focus()
  await page.keyboard.press('Control+Shift+f')
  await expect(page.getByRole('dialog', { name: 'Search canvas' })).toBeVisible()
  await page.keyboard.press('Escape')

  await name.fill('Saved from the quick menu')
  await open(page)
  await query(page).fill('save draft')
  await query(page).press('Enter')
  await expect.poll(async () => (await flows.getFlow({ id: flow.id }, options)).flow?.name).toBe('Saved from the quick menu')
  await open(page)
  const start = page.waitForRequest('**/wormation.v1.RunService/StartRun')
  await choose(page, 'Execute')
  await start

  await name.fill('Still editing')
  await open(page)
  const cancelled = page.waitForEvent('dialog').then((dialog) => dialog.dismiss())
  await choose(page, 'Go to Tables')
  await cancelled
  await expect(name).toHaveValue('Still editing')
  await open(page)
  const confirmed = page.waitForEvent('dialog').then((dialog) => dialog.accept())
  await choose(page, 'Go to Tables')
  await confirmed
  await expect(page).toHaveURL(/\/tables$/)
  await open(page)
  await choose(page, 'New table')
  await expect(page.getByRole('dialog', { name: 'New table' }).getByLabel('Table name')).toBeEmpty()
  await page.keyboard.press('Escape')
  await open(page)
  await choose(page, 'Go to KV')
  await expect(page).toHaveURL(/\/kv-store$/)
  await open(page)
  await choose(page, 'Go to Variables')
  await expect(page).toHaveURL(/\/variables$/)
  await page.goto(`/flows?folder=${folder.id}`)
  await page.route('**/wormation.v1.SearchService/SearchTenant', (route) => route.fulfill({ status: 503 }), { times: 1 })
  await open(page)
  await query(page).fill('new folder')
  await expect(menu(page).getByRole('alert')).toBeVisible()
  await choose(page, 'New folder')
  const folderForm = page.getByRole('dialog', { name: 'New folder' })
  await expect(folderForm.getByRole('combobox', { name: 'Parent folder' })).toContainText(folder.name)
  await folderForm.getByRole('button', { name: 'Cancel' }).click()

  await open(page)
  await choose(page, 'New flow')
  await expect(page.getByRole('textbox', { name: 'Flow name' })).toHaveValue('Untitled flow')
  const id = new URL(page.url()).pathname.split('/').pop()
  if (!id) throw new Error('No new flow selected')
  expect((await flows.getFlow({ id }, options)).flow?.folderId).toBe(folder.id)
  await open(page)
  await query(page).fill(flow.id)
  await menu(page).getByRole('option', { name: /Saved from the quick menu/ }).click()
  await expect(name).toHaveValue('Saved from the quick menu')
  await open(page)
  await expect(menu(page).getByRole('group', { name: 'Flow editor actions' })).toBeVisible()
  await expect(menu(page).getByRole('option', { name: 'New flow', exact: true })).toHaveCount(0)
})

test('tenant switch respects edits and clears the old search in other tabs', async ({ page, context, baseURL }) => {
  if (!baseURL) throw new Error('Missing test base URL')
  const { flows, team, search, user, options } = await clients(baseURL)
  const { tenantId } = await team.createTenant({ name: 'Quick switch workspace', slug: 'quick-switch-workspace' }, options)
  const { flow } = await flows.createFlow({ name: 'Quick switch private flow' }, options)
  if (!flow) throw new Error('Missing test flow')
  expect((await search.searchTenant({ query: flow.id, expectedTenantId: user.tenantId }, options)).groups[0]?.results[0]?.id).toBe(flow.id)
  await expect(search.searchTenant({ query: flow.id, expectedTenantId: tenantId }, options)).rejects.toMatchObject({ code: Code.FailedPrecondition })
  await team.switchTenant({ tenantId }, options)
  expect((await search.searchTenant({ query: flow.id, expectedTenantId: tenantId, kind: SearchKind.FLOW }, options)).groups).toEqual([])

  await signIn(page, `/flows/${flow.id}`)
  await page.getByRole('button', { name: /^Default / }).click()
  const name = page.getByRole('textbox', { name: 'Flow name' })
  await expect(name).toHaveValue(flow.name)
  await name.fill('Dirty draft before switch')
  const other = await context.newPage()
  await other.goto('/flows')
  await open(other)
  await query(other).fill('Quick switch private')
  await expect(menu(other).getByRole('option', { name: /Quick switch private flow/ })).toBeVisible()
  await open(page)
  await choose(page, 'Switch tenant')
  const picker = page.getByRole('dialog', { name: 'Switch tenant' })
  const input = picker.getByRole('combobox', { name: 'Filter tenants' })
  await expect(input).toBeFocused()
  await input.fill('Quick switch workspace')
  const cancelled = page.waitForEvent('dialog').then((dialog) => dialog.dismiss())
  await input.press('Enter')
  await cancelled
  await expect(page.locator('input[aria-label="Flow name"]')).toHaveValue('Dirty draft before switch')
  await expect(menu(other).getByRole('option', { name: /Quick switch private flow/ })).toBeVisible()

  await page.route('**/wormation.v1.TeamService/SwitchTenant', (route) => route.fulfill({ status: 503 }), { times: 1 })
  const allowed = page.waitForEvent('dialog').then((dialog) => dialog.accept())
  await input.press('Enter')
  await allowed
  await expect(picker.getByRole('alert')).toBeVisible()
  await expect(page).toHaveURL(new RegExp(`/flows/${flow.id}$`))
  let release = () => {}
  const held = new Promise<void>((resolve) => { release = resolve })
  await other.route('**/wormation.v1.SearchService/SearchTenant', async (route) => {
    await held
    await route.continue().catch(() => undefined)
  }, { times: 1 })
  const inFlight = other.waitForRequest('**/wormation.v1.SearchService/SearchTenant')
  await query(other).fill('Quick switch privat')
  await inFlight
  const confirmed = page.waitForEvent('dialog').then((dialog) => dialog.accept())
  await input.press('Enter')
  await confirmed
  await expect(page).toHaveURL(/\/flows$/)
  await expect(page.getByRole('button', { name: 'Active tenant: Quick switch workspace' })).toBeVisible()
  await expect(menu(other)).toBeHidden()
  await expect(other.getByRole('button', { name: 'Active tenant: Quick switch workspace' })).toBeVisible()
  release()
  await open(other)
  await expect(query(other)).toBeEmpty()
})

test('resource shortcuts use exact IDs and respect role and token scopes', async ({ browser, page, baseURL }) => {
  if (!baseURL) throw new Error('Missing test base URL')
  const { auth, credentials, flows, runs, tables, search, options, team } = await clients(baseURL)
  const { flow } = await flows.createFlow({ name: 'Quick permissions invoice' }, options)
  if (!flow) throw new Error('Missing test flow')
  const credentialName = 'Quick permissions credential'
  const first = await credentials.createCredential({ name: credentialName, type: 'mqtt', fields: { host: 'first.test' } }, options)
  const second = await credentials.createCredential({ name: credentialName, type: 'mqtt', fields: { host: 'second.test' } }, options)
  if (!first.credential || !second.credential) throw new Error('Missing credentials')
  const selected = second.credential
  const { schema } = await tables.editTable({ change: { case: 'createName', value: 'Quick permissions table' } }, options)
  const table = schema?.table
  if (!table) throw new Error('Missing internal table')
  const { runId } = await runs.startRun({ flowId: flow.id, draft: flow }, options)

  const scoped = await auth.issueApiToken({ name: 'Quick permissions token', scopes: ['flows:read'] }, options)
  const delegated = { headers: { authorization: `Bearer ${scoped.token}` } }
  const results = await search.searchTenant({ query: 'Quick permissions' }, delegated)
  expect(results.groups.map((group) => group.kind)).toEqual([SearchKind.FLOW])
  await expect(search.searchTenant({ query: credentialName, kind: SearchKind.CREDENTIAL }, delegated)).resolves.toMatchObject({ groups: [] })

  await signIn(page, '/flows')
  // Restoring the last list filters changes the URL, which closes an open menu.
  await expect(page.getByRole('status').filter({ hasText: /\d+ flows?\s*$/ })).toBeVisible()
  await open(page)
  await query(page).fill(selected.id)
  await expect(menu(page).getByRole('group', { name: 'Credentials', exact: true }).getByRole('option', { name: /Quick permissions credential/ })).toBeVisible()
  await query(page).press('Enter')
  await expect(page).toHaveURL((url) => url.pathname === '/credentials' && url.searchParams.get('credential') === selected.id)
  await expect(page.locator(`#credential-${selected.id}`)).toBeFocused()
  await expect(page.locator(`#credential-${first.credential.id}`)).toHaveCount(0)
  await open(page)
  await query(page).fill('Quick permissions table')
  await choose(page, `${table.name} Unfiled`)
  await expect(page).toHaveURL(new RegExp(`/tables/${table.id}$`))
  await open(page)
  await query(page).fill(runId)
  await menu(page).getByRole('group', { name: 'Executions', exact: true })
    .getByRole('option', { name: /Quick permissions invoice/ }).click()
  await expect(page).toHaveURL((url) => url.pathname === `/flows/${flow.id}` && url.searchParams.get('run') === runId)

  const viewer = { email: 'quick-menu-viewer@example.test', password: 'quick-menu-test-password' }
  const { token } = await team.invite({ email: viewer.email, role: 'viewer' }, options)
  await team.redeemInvitation({ token, displayName: 'Quick menu viewer', password: viewer.password })
  const context = await browser.newContext({ baseURL })
  try {
    const readOnly = await context.newPage()
    await signIn(readOnly, `/flows/${flow.id}`, viewer)
    await expect(readOnly.getByRole('textbox', { name: 'Flow name' })).toHaveValue(flow.name)
    await open(readOnly)
    await expect(menu(readOnly).getByRole('option', { name: 'Search canvas', exact: true })).toBeVisible()
    await expect(menu(readOnly).getByRole('option', { name: /Save draft|Add node|Execute|New flow|Switch tenant|Go to Credentials|Go to Variables/ })).toHaveCount(0)
    await query(readOnly).fill('Quick permissions')
    await expect(menu(readOnly).getByRole('option', { name: 'Quick permissions invoice', exact: true })).toBeVisible()
    await expect(menu(readOnly).getByRole('option', { name: /Quick permissions credential/ })).toHaveCount(0)
  } finally {
    await context.close()
  }
})
