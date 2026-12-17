import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { createGrpcWebTransport } from '@connectrpc/connect-web'
import { expect, test, type Page } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }

async function open(page: Page, baseUrl: string | undefined, type: string, name: string, config: object) {
  if (!baseUrl) throw new Error('Missing fixture URL')
  const transport = createGrpcWebTransport({ baseUrl })
  const { token } = await createClient(AuthService, transport).login(account)
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: `Expanded ${name}`, nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'edit', type, x: 300, configJson: JSON.stringify(config) },
    ], edges: [{ from: 'start', to: 'edit' }],
  } }, { headers: { Authorization: `Bearer ${token}`, 'x-wormation-node-versions': '1' } })
  if (!flow) throw new Error('Missing flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const node = page.locator('.rm-node').filter({ hasText: name }).locator('.node-tile')
  await node.dblclick()
  return node
}

test('expand node details, edit nested JSON and restore the sidebar', async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1280, height: 720 })
  const node = await open(page, baseURL, 'core.splitOut', 'Split Out', { field: 'items' })
  const expand = page.getByRole('button', { name: 'Expand node details' })
  const restore = page.getByRole('button', { name: 'Restore sidebar' })
  const inline = page.getByLabel('Node configuration JSON', { exact: true })
  const opener = page.getByRole('button', { name: 'Expand editor' })
  await page.getByText('Edit as JSON').click()
  await inline.fill('{"field":')
  const position = await node.boundingBox()
  await expand.click()
  await expect(restore).toBeInViewport()
  await expect(inline).toHaveValue('{"field":')
  await opener.press('Enter')
  await page.keyboard.press('Escape')
  await expect(opener).toBeFocused()
  await inline.fill('{"field":"pending"}')
  await inline.press('Escape')
  await expect(expand).toBeFocused()
  await expect.poll(() => node.boundingBox()).toEqual(position)
  await expect(inline).toHaveValue('{"field":"pending"}')
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await expand.press('Enter')
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(restore).toBeInViewport()
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
  await opener.press('Enter')
  await page.getByLabel(/Expanded.*JSON/i).fill('{"field":"saved"}')
  await page.getByRole('button', { name: 'Apply', exact: true }).press('Enter')
  await expect(opener).toBeFocused()
  await restore.press('Enter')
  await page.setViewportSize({ width: 1280, height: 720 })
  await expect(expand).toBeFocused()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node.dblclick()
  await expect(page.getByLabel('Array field', { exact: true })).toHaveValue('saved')
  await page.locator('.rm-node').filter({ hasText: 'Start' }).locator('.node-tile').dblclick()
  await expand.press('Enter')
  await page.getByRole('tab', { name: 'Settings' }).click()
  await restore.click()
  await expect(page.getByRole('tab', { name: 'Settings' })).toHaveAttribute('aria-selected', 'true')
})

test('a viewer can expand a node without gaining edit controls', async ({ page, browser, baseURL }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  await open(page, baseURL, 'core.splitOut', 'Split Out', { field: 'products' })
  const transport = createGrpcWebTransport({ baseUrl: baseURL })
  const { token } = await createClient(AuthService, transport).login(account)
  const team = createClient(TeamService, transport)
  const email = 'details-viewer@example.test'
  const invitation = await team.invite({ email, role: 'viewer' }, { headers: { Authorization: `Bearer ${token}` } })
  await team.redeemInvitation({ token: invitation.token, displayName: 'Details viewer', password: account.password })
  const viewer = await browser.newPage()
  try {
    await viewer.goto(page.url())
    await viewer.getByLabel('Email', { exact: true }).fill(email)
    await viewer.getByLabel('Password', { exact: true }).fill(account.password)
    await viewer.getByRole('button', { name: 'Sign in', exact: true }).click()
    await viewer.locator('.rm-node').filter({ hasText: 'Split Out' }).locator('.node-tile').dblclick()
    await viewer.getByRole('button', { name: 'Expand node details' }).click()
    const dialog = viewer.getByRole('dialog', { name: 'Split Out' })
    await expect(dialog).toBeVisible()
    await expect(dialog.getByRole('button', { name: /Delete node|Test this node|Expand editor/ })).toHaveCount(0)
    await expect(dialog.getByLabel('Array field', { exact: true })).not.toBeEditable()
    await dialog.getByRole('button', { name: 'Close', exact: true }).click()
    await expect(viewer.getByRole('button', { name: 'Expand node details' })).toHaveCount(0)
  } finally {
    await viewer.close()
  }
})

test('expanded plugin credential picker keeps its selection', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_PLUGIN_DETAILS !== '1', 'Set E2E_PLUGIN_DETAILS=1 to build the WASM credential fixture')
  const runtime = process.env.E2E_RUNTIME
  if (!baseURL || !runtime) throw new Error('Missing fixture')
  const transport = createGrpcWebTransport({ baseUrl: baseURL })
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const plugins = createClient(PluginService, transport)
  const { plugin } = await plugins.uploadPlugin({
    component: readFileSync(join(runtime, 'network.wasm')),
    manifestJson: JSON.stringify({
      id: 'details', version: '1.0.0', kinds: ['example.hello'], hosts_from_credentials: true,
      credential_types: [{ id: 'token', label: 'Fixture token', fields: [{ name: 'token', label: 'Token', secret: true }],
        auth: { kind: 'bearer', token: 'token' }, test_path: '/test' }],
      credential_bindings: [{ type: 'token', kinds: ['example.hello'] }],
    }),
  }, caller)
  const type = plugin?.credentialRequests[0]?.id
  const kind = plugin?.kinds[0]
  if (!plugin || !type || !kind) throw new Error('Missing plugin descriptor')
  await plugins.setPluginActivation({ package: plugin.package, version: plugin.version, enabled: true, approvedTypes: [type] }, caller)
  const { credential } = await createClient(CredentialService, transport).createCredential({
    name: 'Details fixture', type, fields: { origin: 'https://example.test', token: 'fixture' },
  }, caller)
  if (!credential) throw new Error('Missing fixture credential')
  await open(page, baseURL, kind, 'Hello Plugin', { credential: credential.id })
  await page.getByRole('button', { name: 'Expand node details' }).click()
  const picker = page.locator('#edit-credential')
  await picker.click()
  await expect(page.getByRole('option', { name: 'Details fixture' })).toBeVisible()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Restore sidebar' }).click()
  await expect(picker).toContainText('Details fixture')
})

test('upgrade Map Fields and preview ordered transforms', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED !== '1', 'Requires worker capability activation')
  const node = await open(page, baseURL, 'core.mapFields', 'Map Fields', { version: 1, rules: [
    { from: ['email'], to: ['contact', 'email'] },
    { from: ['tags'], to: ['tags'] },
    { from: ['id'], to: ['customerId'] },
  ] })
  await page.getByText('Preview upgrade to v2').click()
  await page.getByRole('button', { name: 'Upgrade draft' }).click()
  await expect(page.getByText(/Behavior v2/)).toBeVisible()
  await page.getByText('Edit field mapping').click()
  const dialog = page.getByRole('dialog', { name: 'Map Fields' })
  const add = dialog.getByLabel('Add transform')
  await add.nth(0).selectOption({ label: 'Trim' })
  await add.nth(0).selectOption({ label: 'Lowercase' })
  await dialog.getByLabel('Move step 2 up').press('Enter')
  await dialog.getByText('Undo', { exact: true }).click()
  await add.nth(1).selectOption({ label: 'Split' })
  await add.nth(1).selectOption({ label: 'Custom' })
  const expression = dialog.getByLabel('tags transform 2')
  await expression.press('ControlOrMeta+a')
  await page.keyboard.insertText('{{ mapBy($value, lower(trim($value))) }}')
  await dialog.getByText('Define fields or paste JSON').click()
  await dialog.getByPlaceholder('Temporary sample records').fill('{"email":"  Ada@EXAMPLE.org ","tags":" Red, Blue ","id":"007"}')
  await dialog.getByText('Read JSON').click()
  await dialog.getByText('Use schema').click()
  const preview = page.waitForResponse(r => r.url().endsWith('/PreviewMapping'))
  await dialog.getByText('Preview 1 rows').click()
  await preview
  const output = dialog.locator('pre').filter({ hasText: /"ada@example\.org"/ })
  expect(JSON.parse(await output.innerText())).toEqual({ value: {
    contact: { email: 'ada@example.org' }, tags: ['red', 'blue'], customerId: '007',
  } })
  await dialog.getByText('Apply mapping').click()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node.dblclick()
  await page.getByText('Edit field mapping').click()
  await expect(expression).toContainText('mapBy')
  await expect(dialog.locator('.cm-content').first()).toContainText('trim($value)')
})

test('scroll, resize, preview and map sixty fields without dragging', async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  const sources = Array.from({ length: 60 }, (_, i) => ({ path: [`field${i}`], type: 'string' }))
  const rules = sources.slice(0, 50).map(({ path }) => ({ from: path, to: path }))
  await open(page, baseURL, 'core.mapFields', 'Map Fields', { version: 1, sources, targets: sources, rules })
  await page.getByText('Edit field mapping').click()
  const dialog = page.getByRole('dialog', { name: 'Map Fields' })
  const apply = dialog.getByText('Apply mapping')
  const source = dialog.getByLabel('Search source')
  const target = dialog.getByLabel('Search target')
  for (const [width, height] of [[1440, 900], [1280, 720]]) {
    await page.setViewportSize({ width, height })
    await expect(apply).toBeInViewport()
    await expect.poll(() => dialog.evaluate(root => {
      const path = root.querySelector('svg > path[d^="M"][stroke-width="1"]')
      const field = root.querySelector('[data-end^="source"]')?.getBoundingClientRect()
      if (!(path instanceof SVGPathElement) || !field) return false
      const start = path.getPointAtLength(0)
      const box = path.ownerSVGElement!.getBoundingClientRect()
      return Math.abs(box.left + start.x - field.right) < 2 && Math.abs(box.top + start.y - field.top - field.height / 2) < 2
    })).toBe(true)
    for (const section of await dialog.locator('section').all()) {
      expect(await section.evaluate(el => (el.scrollTop = el.scrollHeight, el.scrollTop))).toBeGreaterThan(0)
      await expect(apply).toBeInViewport()
      await section.evaluate(el => el.scrollTop = 0)
    }
  }
  await dialog.getByText('Define fields or paste JSON').click()
  await dialog.getByPlaceholder('Temporary sample records').fill(JSON.stringify(Object.fromEntries(sources.map(f => [f.path[0], 'value']))))
  await dialog.getByText('Read JSON').click()
  await dialog.getByText('Use schema', { exact: true }).click()
  await dialog.getByText('Preview 1 rows').click()
  await expect(dialog.getByText('Preview results')).toBeVisible()
  await expect(apply).toBeInViewport()
  await dialog.getByText('Preview results').click()
  await source.fill('field59')
  await target.fill('field51')
  const choose = async () => {
    await dialog.getByRole('button', { name: 'field59 string' }).press('Enter')
    await dialog.getByRole('button', { name: 'field51 string' }).press('Enter')
    await expect(dialog.getByText('Rules · 51/128')).toBeVisible()
  }
  await choose()
  await page.setViewportSize({ width: 390, height: 844 })
  await dialog.getByText('Undo').click()
  await expect(source).toHaveValue('field59')
  await expect(dialog.getByText('Rules · 50/128')).toBeVisible()
  await choose()
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
  await expect(apply).toBeInViewport()
  await apply.click()
  await expect(dialog).toBeHidden()
  await expect(page.getByText('Edit field mapping')).toBeFocused()
})

for (const code of [true, false]) test(`keyboard draft and reload: ${code ? 'Code' : 'JSON'}`, async ({ page, baseURL }) => {
  test.skip(code && !process.env.E2E_CODE_COMPONENT, 'Build just plugin-code and set E2E_CODE_COMPONENT')
  const node = code
    ? await open(page, baseURL, 'core.code', 'Code', { source: '// hello\n'.repeat(200) + 'return items;' })
    : await open(page, baseURL, 'core.set', 'Edit Fields', { assignments: [] })
  const inline = page.getByLabel('Node configuration JSON', { exact: true })
  const opener = page.getByRole('button', { name: 'Expand editor' })
  const dialog = page.getByRole('dialog')
  const area = code ? dialog.locator('.cm-content') : dialog.locator('textarea')
  if (!code) {
    await page.getByText('Edit as JSON').press('Enter')
    await inline.fill('{"incomplete":')
    await inline.press('Tab')
    await expect(opener).toBeFocused()
  }
  await opener.press('Enter')
  await area.press('ControlOrMeta+a')
  if (code) {
    await area.press('Control+Space')
    await expect(dialog.getByRole('option').first()).toBeVisible()
    await area.press('Escape')
    await expect(dialog.getByRole('option')).toHaveCount(0)
    await expect(dialog).toBeVisible()
  }
  await page.keyboard.insertText('// discard;')
  await area.press('Escape')
  await expect(opener).toBeFocused()
  if (!code) await expect(inline).toHaveValue('{"incomplete":')
  await opener.press('Enter')
  if (!code) {
    await dialog.getByText('Apply', { exact: true }).press('Enter')
    await expect(dialog.getByRole('alert')).toBeVisible()
  }
  await area.press('ControlOrMeta+a')
  await page.keyboard.insertText(code ? '  return items; // edited\n' : '{"assignments":[],"extra":"{{ $json.edited }}"}')
  await dialog.getByText('Apply', { exact: true }).press('Enter')
  await expect(opener).toBeFocused()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).press('Enter')
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node.dblclick()
  if (!code) await page.getByText('Edit as JSON').press('Enter')
  await opener.press('Enter')
  if (code) await expect(area).toContainText('edited')
  else await expect(area).toHaveValue(/json.edited/)
  await dialog.getByText('Cancel', { exact: true }).press('Enter')
  await expect(opener).toBeFocused()
})
