import { resolve } from 'node:path'

import { createClient } from '@connectrpc/connect'
import { chooseFlowAction } from './flowActions'
import { createTestTransport } from './transport'
import { expect, test, type Locator, type Page } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'

const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const captureOnly = process.env.GUIDE_SCREENSHOT
const capture = process.env.GUIDE_SCREENSHOTS === '1' || !!captureOnly
const guide = (page: Page) => page.getByRole('dialog', { name: 'User Guide' })
const help = (page: Page) => page.getByRole('link', { name: 'Help', exact: true })

async function signIn(page: Page, account = admin) {
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page).not.toHaveURL(/\/login(?:\?|$)/)
}

async function showHelp(page: Page, title: string) {
  await help(page).click()
  await expect(guide(page).getByRole('heading', { name: title, exact: true })).toBeVisible()
}

async function screenshot(page: Page, file: string, area: Locator, width: number, height: number) {
  if (!capture || (captureOnly && file !== captureOnly)) return
  await page.evaluate(() => document.fonts.ready)
  const box = await area.boundingBox()
  if (!box) throw new Error(`Could not find screenshot area: ${file}`)
  await page.screenshot({
    path: resolve(import.meta.dirname, '../public/help-screenshots', file),
    animations: 'disabled',
    clip: { x: box.x, y: box.y, width: Math.min(box.width, width), height: Math.min(box.height, height) },
  })
}

test('public help preserves an invitation and direct URLs resume after sign-in', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 720 })
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' })
  await page.goto('/invite#sample-invitation-token')
  const name = page.getByLabel('Display name')
  await name.fill('Maya Patel')
  await expect(help(page)).toHaveAttribute('href', '/help/invitation')
  await help(page).press('Enter')
  await expect(guide(page).getByRole('heading', { name: 'Invitation', exact: true })).toBeFocused()
  const technicalDocs = guide(page).getByRole('link', { name: /^Technical docs/ })
  await expect(technicalDocs).toBeVisible()
  await expect(technicalDocs).toHaveAttribute('href', 'https://docs.wormation.com')
  await expect(technicalDocs).toHaveAttribute('target', '_blank')
  await guide(page).getByRole('button', { name: 'Guide contents' }).press('Enter')
  const nav = guide(page).getByRole('navigation', { name: 'User Guide topics' })
  await expect(nav.getByRole('link')).toHaveText(['Guide contents', 'Sign in', 'Invitation'])
  await nav.getByRole('link', { name: 'Sign in', exact: true }).press('Enter')
  await expect(guide(page).getByRole('heading', { name: 'Sign in', exact: true })).toBeFocused()
  await expect.poll(() => guide(page).evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true)
  for (let index = 0; index < 6; index++) {
    await page.keyboard.press('Tab')
    await expect.poll(() => guide(page).evaluate((element) => element.contains(document.activeElement))).toBe(true)
  }
  await page.keyboard.press('Escape')
  await expect(help(page)).toBeFocused()
  await expect(name).toHaveValue('Maya Patel')
  await expect(page).toHaveURL(/\/invite#sample-invitation-token$/)

  await page.goto('/help/no-such-topic')
  await expect(guide(page).getByRole('heading', { name: 'Article not found' })).toBeVisible()
  await guide(page).getByRole('link', { name: 'Open guide contents' }).click()
  await expect(guide(page).getByRole('heading', { name: 'Guide contents' })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('button', { name: 'Open User Guide' })).toBeFocused()

  await page.goto('/help/library#drafts')
  await expect(page).toHaveURL(/\/login\?redirect=/)
  await showHelp(page, 'Sign in')
  await guide(page).getByRole('button', { name: 'Close', exact: true }).click()
  await signIn(page)
  await expect(page).toHaveURL(/\/help\/library#drafts$/)
  await expect(guide(page).getByRole('heading', { name: 'Work with Drafts' })).toBeFocused()
  await page.reload()
  await expect(guide(page).getByRole('heading', { name: 'Work with Drafts' })).toBeFocused()
  await expect(guide(page).getByRole('link', { name: /Article permalink/ })).toHaveAttribute('href', '/help/library#drafts')
})

test('guide contents follow the signed-in menu while standalone articles preserve permissions', async ({ page, browser, baseURL }) => {
  if (!baseURL) throw new Error('The guide fixture requires a Playwright base URL')
  const transport = createTestTransport(baseURL)
  const account = createClient(AuthService, transport)
  const team = createClient(TeamService, transport)
  const { token } = await account.login(admin)
  await page.goto('/flows')
  await signIn(page)

  await page.goto('/admin/settings/workers')
  await expect(page.getByRole('columnheader', { name: 'Queue / execution store' })).toBeVisible()
  await expect(page.getByRole('cell', { name: 'postgres / postgres' }).first()).toBeVisible()
  await showHelp(page, 'Workers')
  const nav = guide(page).getByRole('navigation', { name: 'User Guide topics' })
  await expect(nav.getByRole('link', { name: 'Workers' })).toHaveAttribute('aria-current', 'page')
  await expect(nav.getByRole('link', { name: 'Team' })).toBeVisible()
  await guide(page).getByRole('button', { name: 'Close', exact: true }).click()
  await page.setViewportSize({ width: 1120, height: 430 })
  await page.goto('/admin/settings/system')
  const settings = page.getByRole('region', { name: 'System overview', exact: true })
  const queue = settings.getByRole('region', { name: 'Queue & execution' })
  await expect(queue.getByText('Connected', { exact: true })).toBeVisible()
  await expect(queue.getByText('postgres', { exact: true })).toHaveCount(3)
  const scrollSettings = () => settings.evaluate((element) => {
    element.scrollTop = 80
    return element.scrollTop
  })
  await expect.poll(scrollSettings).toBe(80)
  await showHelp(page, 'System overview')
  await page.keyboard.press('Escape')
  await expect(help(page)).toBeFocused()
  expect(await settings.evaluate((element) => element.scrollTop)).toBe(80)

  for (const role of ['viewer', 'operator', 'editor', 'admin']) {
    const user = { email: `guide-${role}@example.test`, password: 'guide-browser-test-password' }
    const invitation = await team.invite({ email: user.email, role }, { headers: { Authorization: `Bearer ${token}` } })
    await team.redeemInvitation({ token: invitation.token, displayName: `Guide ${role}`, password: user.password })
    const context = await browser.newContext({ baseURL })
    try {
      const signedIn = await context.newPage()
      await signedIn.goto('/help/admin-settings/workers')
      await signIn(signedIn, user)
      const dialog = guide(signedIn)
      await expect(dialog.getByRole('heading', { name: 'Workers', exact: true })).toBeVisible()
      const contents = dialog.getByRole('navigation', { name: 'User Guide topics' })
      const primary = ['Flows', 'Flow editor', 'Flow archive']
      if (role !== 'viewer') primary.push('Flow health')
      primary.push('Webhooks', 'Schedules', 'Node updates', 'Data Flow Map')
      primary.push('Library')
      if (role === 'editor' || role === 'admin') primary.push('Package draft')
      if (role !== 'viewer') primary.push('Executions', 'Approvals', 'Chat')
      primary.push('Tables', 'Table', 'KV', 'Dashboards')
      if (role === 'editor' || role === 'admin') primary.push('AI', 'Credentials', 'Variables')
      const settings = role === 'admin'
        ? ['Admin settings', 'Team', 'Tenant profile', 'Retention', 'Plugins', 'Environments', 'Git sync', 'MCP workflow endpoints', 'Flow assistant', 'OAuth apps', 'Secret managers']
        : []
      await expect(contents.getByRole('link')).toHaveText([
        'Guide contents', ...primary, 'My profile', ...settings, 'API tokens', 'MCP connections', 'Open-source licenses', 'Account controls', 'Sign in', 'Invitation',
      ])
      await signedIn.goto('/admin/settings/workers')
      await expect(signedIn).toHaveURL(/\/flows$/)
      const healthLink = signedIn.getByRole('link', { name: 'Overview', exact: true })
      if (role === 'viewer' || role === 'editor') {
        await signedIn.getByRole('searchbox', { name: 'Search flows, tags, and folders' }).fill('unrelated')
        await expect(signedIn).toHaveURL(/[?&]q=unrelated/)
        const filtered = signedIn.url()
        await healthLink.click()
        await expect(signedIn).toHaveURL(role === 'viewer' ? /\/flows\/webhooks$/ : /\/flows\/health$/)
        const overview = signedIn.url()
        await signedIn.setViewportSize({ width: 375, height: 812 })
        const map = signedIn.getByRole('navigation', { name: 'Flow overview' }).getByRole('link', { name: 'Data Flow Map' })
        await map.press('Enter')
        await expect(signedIn).toHaveURL(/\/flows\/data-flow-map$/)
        await signedIn.reload()
        await expect(map).toHaveAttribute('aria-current', 'page')
        await expect(signedIn.getByRole('searchbox', { name: 'Search flows or systems' })).toHaveValue('')
        const mapCounts = signedIn.getByRole('status').filter({ hasText: /\d+ flows?/ })
        await expect(mapCounts).toBeVisible()
        await expect(mapCounts).toContainText(/\d+ shared systems?/)
        await signedIn.goBack()
        await expect(signedIn).toHaveURL(overview)
        await signedIn.goBack()
        await expect(signedIn).toHaveURL(filtered)
        await signedIn.setViewportSize({ width: 1280, height: 900 })
        await signedIn.getByRole('searchbox', { name: 'Search flows, tags, and folders' }).clear()
        await expect(signedIn).not.toHaveURL(/[?&]q=/)
      }
      if (role === 'viewer') {
        await healthLink.click()
        await expect(signedIn).toHaveURL(/\/flows\/webhooks$/)
        await expect(signedIn.getByRole('navigation', { name: 'Flow overview' }).getByRole('link')).toHaveText([/^Webhooks/, 'Schedules', 'Node updates', 'Data Flow Map'])
        await signedIn.getByRole('link', { name: 'Schedules', exact: true }).click()
        await expect(signedIn.getByRole('searchbox', { name: 'Search schedules' })).toBeVisible()
        await expect(signedIn.getByRole('link', { name: 'Health', exact: true })).toHaveCount(0)
        for (const path of ['/flows/health', '/published-fleet']) {
          await signedIn.goto(path)
          await expect(signedIn).toHaveURL(/\/flows(?:\?view=folders)?$/)
        }
      } else {
        await healthLink.click()
        await expect(signedIn).toHaveURL(/\/flows\/health$/)
        await expect(signedIn.getByRole('button', { name: 'Export published flows' })).toHaveCount(0)
        if (role === 'admin') {
          await signedIn.goto('/admin/settings/environments')
          await expect(signedIn.getByRole('button', { name: 'Export published flows' })).toBeVisible()
        }
      }
    } finally {
      await context.close()
    }
  }
})

test('illustrated guide tasks preserve editor, library, and table context', async ({ page }) => {
  test.setTimeout(75_000)
  await page.setViewportSize({ width: 1120, height: 780 })
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  await page.goto('/flows')
  await signIn(page)
  await showHelp(page, 'Flows')
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'New flow', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Add a node after Start' })).toBeVisible()
  const name = page.getByRole('textbox', { name: 'Flow name' })
  await name.fill('Check one order')
  await expect(page.getByRole('button', { name: 'Save draft*', exact: true })).toBeEnabled()
  const flowUrl = page.url()
  await page.route('**/help-screenshots/*.png', (route) => route.abort())
  await expect(help(page)).toHaveAttribute('href', '/help/flows/editor')
  await showHelp(page, 'Flow editor')
  const [technicalDocsBounds, closeBounds] = await Promise.all([
    guide(page).getByRole('link', { name: /^Technical docs/ }).boundingBox(),
    guide(page).getByRole('button', { name: 'Close', exact: true }).boundingBox(),
  ])
  if (!technicalDocsBounds || !closeBounds) throw new Error('Expected the Technical docs link and Close button to be visible')
  expect(technicalDocsBounds.x + technicalDocsBounds.width).toBeLessThan(closeBounds.x)

  const nodeOverview = guide(page).getByRole('link', { name: /^Browse all nodes/ })
  await expect(nodeOverview).toHaveAttribute('href', 'https://docs.wormation.com/wormation/next/node-overview.html')
  await expect(nodeOverview).toHaveAttribute('target', '_blank')
  await expect(guide(page).getByText(/connect Start to a Limit node/)).toBeVisible()
  await guide(page).getByRole('link', { name: 'Table', exact: true }).click()
  await expect(guide(page).getByRole('heading', { name: 'Table', exact: true })).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(help(page)).toBeFocused()
  await expect(name).toHaveValue('Check one order')
  await expect(page).toHaveURL(flowUrl)

  await page.getByRole('button', { name: 'Add a node after Start' }).click()
  await page.getByRole('combobox', { name: 'Search nodes' }).fill('Limit')
  await page.getByRole('option').filter({ has: page.getByText('Limit', { exact: true }) }).click()
  const limit = page.getByLabel('Maximum items', { exact: true })
  await limit.fill('1')
  const nodePanel = page.locator('aside').filter({ has: page.getByRole('tab', { name: 'Parameters', exact: true }) })
  await screenshot(page, 'flow-parameters.png', nodePanel, 500, 518)
  if (capture && (!captureOnly || captureOnly === 'date-formats.png')) {
    const mode = page.getByRole('group', { name: 'Maximum items value mode' })
    await mode.getByRole('button', { name: 'Expression', exact: true }).click()
    await nodePanel.getByRole('button', { name: 'Expand expression and preview' }).click()
    const editor = page.getByRole('dialog', { name: 'Edit expression' })
    await editor.getByRole('button', { name: 'Date & time' }).click()
    const reference = editor.getByRole('region', { name: 'Expression help' })
    await reference.getByRole('button', { name: 'Format codes' }).click()
    await reference.getByRole('searchbox').fill('microseconds')
    await expect(reference.getByRole('button', { name: 'Insert %.6f' })).toBeVisible()
    await reference.scrollIntoViewIfNeeded()
    await screenshot(page, 'date-formats.png', reference, 640, 480)
    await editor.getByRole('button', { name: 'Cancel' }).click()
    await mode.getByRole('button', { name: 'Plain', exact: true }).click()
  }
  if (capture && (!captureOnly || captureOnly === 'flow-canvas-actions.png')) {
    await page.getByRole('region', { name: 'Flow canvas' }).press('Shift+F10')
    const actions = page.getByRole('menu', { name: 'Canvas actions' })
    await expect(actions).toBeVisible()
    await screenshot(page, 'flow-canvas-actions.png', actions, 260, 200)
    await page.keyboard.press('Escape')
  }
  const runInput = page.getByRole('dialog', { name: 'Run input' })
  await chooseFlowAction(page, 'Run input…')
  await runInput.getByLabel('Run input JSON').fill('{"order":"A-104","status":"ready"}')
  await runInput.getByRole('button', { name: 'Execute', exact: true }).click()
  const limitTile = page.locator('.rm-node').filter({ has: page.getByText('Limit', { exact: true }) })
  await expect(limitTile.getByRole('img', { name: 'succeeded' })).toBeVisible()
  await limitTile.locator('.node-tile').dblclick()
  await page.getByRole('tab', { name: 'Output', exact: true }).click()
  await expect(page.getByRole('cell', { name: 'A-104' })).toBeVisible()
  await screenshot(page, 'flow-output.png', nodePanel, 500, 390)
  await page.unroute('**/help-screenshots/*.png')

  await page.getByRole('button', { name: 'Fit View', exact: true }).click()
  await page.getByRole('button', { name: 'Add a node after Limit' }).click()
  await page.getByRole('combobox', { name: 'Search nodes' }).fill('HTTP Request')
  await page.getByRole('option').filter({ has: page.getByText('HTTP Request', { exact: true }) }).click()
  await page.getByLabel('URL', { exact: true }).fill(`http://127.0.0.1:${process.env.E2E_FIXTURE_PORT ?? 18382}/error-with-body`)
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Execute', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Execution failed at HTTP Request' })).toBeVisible()
  await page.getByRole('button', { name: 'Open navigation' }).click()
  await page.getByRole('link', { name: 'Executions', exact: true }).click()
  await expect(page).toHaveURL(/\/executions(?:\?|$)/)
  await showHelp(page, 'Executions')
  await expect(guide(page).getByText(/Set Status to Failed/)).toBeVisible()
  await page.keyboard.press('Escape')
  const pinned = new URL(page.url()).searchParams.get('from')
  await page.getByRole('link', { name: 'Statistics', exact: true }).click()
  const trends = page.getByRole('region', { name: 'Execution trends' })
  await expect(trends).toBeVisible()
  expect(new URL(page.url()).searchParams.get('from')).toBe(pinned)
  await trends.evaluate(el => el.scrollIntoView({ block: 'start' }))
  await screenshot(page, 'execution-statistics.png', trends, 1120, 510)
  await showHelp(page, 'Execution statistics')
  await page.keyboard.press('Escape')
  const statistics = page.url()
  await trends.getByRole('link', { name: /^Failed: / }).last().press('Enter')
  await expect(page.getByText('Rates include only failed executions.', { exact: false })).toBeVisible()
  await page.goBack()
  await expect(page).toHaveURL(statistics)
  await page.reload()
  await page.setViewportSize({ width: 360, height: 780 })
  await page.emulateMedia({ colorScheme: 'dark' })
  const calendar = page.getByRole('region', { name: 'Failure calendar' })
  await expect(calendar).toBeVisible()
  expect(await calendar.evaluate(el => el.scrollWidth <= el.clientWidth)).toBeTruthy()
  await calendar.getByRole('link', { name: /^[1-9]\d* failed/ }).last().press('Enter')
  await expect(page.getByRole('heading', { name: 'Available snapshots' })).toBeVisible()
  await page.goBack()
  await page.setViewportSize({ width: 1120, height: 780 })
  await page.emulateMedia({ colorScheme: 'light' })
  await page.getByRole('button', { name: 'Refresh', exact: true }).click()
  await expect(page).not.toHaveURL(statistics)
  await page.getByRole('link', { name: 'Back to executions' }).click()
  await expect(page.getByRole('heading', { name: 'Available snapshots' })).toBeVisible()
  await page.getByRole('combobox', { name: 'Status', exact: true }).click()
  await page.getByRole('option', { name: 'Failed', exact: true }).click()
  const failedRun = page.getByRole('link', { name: /^Open execution of Check one order,/ }).first()
  await failedRun.click()
  const banner = page.getByRole('region', { name: 'Execution failed at HTTP Request' })
  await expect(banner).toContainText('404')
  await screenshot(page, 'execution-failure.png', banner, 555, 130)
  await banner.getByRole('button', { name: 'Show node' }).click()
  await expect(page.getByRole('region', { name: 'Node failed' })).toBeVisible()

  await page.goto('/library')
  await page.getByRole('button', { name: 'New package', exact: true }).first().click()
  const newPackage = page.getByRole('dialog', { name: 'New package' })
  await newPackage.getByLabel('Package name').fill('demo/order-checks')
  await newPackage.getByLabel('Display title').fill('Order checks')
  await newPackage.getByRole('button', { name: 'Create draft' }).click()
  await expect(page).toHaveURL(/\/library\/drafts\//)
  await showHelp(page, 'Package draft')
  await page.keyboard.press('Escape')
  await page.goto('/library?view=drafts')
  await expect(page.getByRole('heading', { name: 'Order checks' })).toBeVisible()
  if (capture) {
    await page.setViewportSize({ width: 640, height: 780 })
    await screenshot(page, 'library-drafts.png', page.getByRole('region', { name: 'Library', exact: true }), 640, 345)
    await page.setViewportSize({ width: 1120, height: 780 })
  }
  await expect(help(page)).toHaveAttribute('href', '/help/library#drafts')
  await page.setViewportSize({ width: 390, height: 700 })
  await showHelp(page, 'Library')
  await expect(guide(page).getByRole('heading', { name: 'Work with Drafts' })).toBeFocused()
  if (!capture) {
    const image = guide(page).getByRole('img', { name: /Library with the Drafts tab/ })
    await image.scrollIntoViewIfNeeded()
    await expect.poll(() => image.evaluate((element) => element instanceof HTMLImageElement && element.naturalWidth > 0)).toBe(true)
    await expect.poll(() => guide(page).evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true)
  }
  await page.keyboard.press('Escape')
  await expect(page.getByRole('tab', { name: 'Drafts' })).toHaveAttribute('aria-selected', 'true')
  await page.setViewportSize({ width: 1120, height: 780 })

  await page.goto('/tables')
  await page.getByRole('button', { name: 'New table' }).click()
  const newTable = page.getByRole('dialog', { name: 'New table' })
  const tableName = capture ? 'Requests' : 'Guide requests'
  await newTable.getByLabel('Table name').fill(tableName)
  await newTable.getByLabel('Search table icons').fill('clipboard')
  await newTable.getByRole('radio', { name: 'Clipboard Check' }).check()
  await newTable.getByRole('button', { name: 'Save', exact: true }).click()
  await page.getByRole('button', { name: 'Add column' }).click()
  const newColumn = page.getByRole('dialog', { name: 'Add column' })
  await newColumn.getByLabel('Name', { exact: true }).fill('Title')
  await newColumn.getByRole('button', { name: 'Save', exact: true }).click()
  await page.getByRole('button', { name: 'Add row' }).click()
  const cell = page.getByLabel('Title', { exact: true })
  await cell.fill('Review order A-104')
  await cell.press('Enter')
  await page.getByRole('button', { name: 'Edit Title', exact: true }).click()
  await expect(cell).toBeFocused()
  await screenshot(page, 'table-cell.png', page.getByRole('region', { name: `${tableName} sheet` }), 500, 115)
  await cell.press('Escape')
  await showHelp(page, 'Table')
  await expect(guide(page).getByText(/Select Save as view/)).toBeVisible()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Filter Title' }).click()
  await page.getByRole('combobox', { name: 'Filter operator for Title' }).click()
  await page.getByRole('option', { name: 'Contains', exact: true }).click()
  await page.getByLabel('Filter value', { exact: true }).fill('Review')
  await page.getByRole('button', { name: 'Apply filter' }).click()
  const save = page.getByRole('button', { name: 'Save as view' })
  await expect(save).toBeVisible()
  await screenshot(page, 'table-view.png', page.locator('main'), 575, 184)
  await showHelp(page, 'Table')
  await page.keyboard.press('Escape')
  await save.click()
  const saveView = page.getByRole('dialog', { name: 'Save as view' })
  await saveView.getByLabel('View name').fill('Needs review')
  await saveView.getByRole('button', { name: 'Save view' }).click()
  await expect(page.getByRole('combobox', { name: 'Table view' })).toContainText('Needs review')
})
