import { readFileSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { createServer } from 'node:http'
import { join } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { create, toBinary } from '@bufbuild/protobuf'
import { grpcSuccess } from './grpc'
import { createTestTransport } from './transport'
import { expect, test, type Page } from '@playwright/test'
import { presets } from '../src/appearance/presets'
import { AssistantService } from '../src/gen/wormation/v1/assistant_pb'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { LookupPluginChoicesResponseSchema, PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { ColorSchemeMode, SystemService } from '../src/gen/wormation/v1/system_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import bookmarkBundle from '../../examples/node-smoke-tests/fixtures/62-code-bookmark.json' with { type: 'json' }

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }

async function open(page: Page, baseUrl: string | undefined, type: string, name: string, config: object, displayName?: string) {
  if (!baseUrl) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseUrl)
  const { token } = await createClient(AuthService, transport).login(account)
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: `Expanded ${name}`, nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'edit', type, name: displayName, x: 300, configJson: JSON.stringify(config) },
    ], edges: [{ from: 'start', to: 'edit' }],
  } }, { headers: { Authorization: `Bearer ${token}` } })
  if (!flow) throw new Error('Missing flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const node = page.locator('.rm-node').filter({ hasText: displayName ?? name }).locator('.node-tile')
  await node.dblclick()
  return node
}

test('phone editor keeps long node names compact and parameters in view', async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const name = 'Split order lines for downstream processing and customer notifications'
  await open(page, baseURL, 'core.splitOut', 'Split Out', { field: 'items' }, name)
  const editor = page.getByRole('dialog', { name })
  const title = editor.locator('header strong')
  await expect(title).toHaveText(name)
  await expect(title).toBeInViewport({ ratio: 1 })
  const field = editor.getByLabel('Array field', { exact: true })
  await expect(field).toBeInViewport({ ratio: 1 })
  await page.setViewportSize({ width: 320, height: 568 })
  await expect(editor).toHaveCSS('width', '320px')
  await expect(title).toBeInViewport({ ratio: 1 })
  expect(await title.evaluate(el => el.clientHeight / parseFloat(getComputedStyle(el).lineHeight))).toBeLessThanOrEqual(2)
  expect(await editor.locator('aside').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  await expect(field).toBeInViewport({ ratio: 1 })
  await field.fill('products')
  await editor.getByRole('button', { name: 'Show input' }).click()
  await expect(editor.getByRole('region', { name: 'Input', exact: true })).toBeInViewport()
  await editor.getByRole('button', { name: 'Hide input' }).click()
  await expect(field).toHaveValue('products')
  await editor.getByText('Display name and node ID').click()
  await expect(editor.getByLabel('Display name', { exact: true })).toHaveValue(name)
  await expect(editor.getByRole('button', { name: 'Copy node ID' })).toBeVisible()
  await editor.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(editor).toBeHidden()
})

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
  await expect(page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true })).toBeInViewport()
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
  await opener.press('Enter')
  await page.getByLabel(/Expanded.*JSON/i).fill('{"field":"saved"}')
  await page.getByRole('button', { name: 'Apply', exact: true }).press('Enter')
  await expect(opener).toBeFocused()
  await page.setViewportSize({ width: 1280, height: 720 })
  await restore.press('Enter')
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

test('drag the sidebar divider in both directions at the sidebar width limit', async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1280, height: 800 })
  await open(page, baseURL, 'core.splitOut', 'Split Out', { field: 'items' })
  const input = page.getByRole('region', { name: 'Input', exact: true })
  const editor = page.getByRole('complementary').filter({ has: page.getByRole('tab', { name: 'Parameters' }) })
  const divider = page.getByRole('separator', { name: 'Resize node editor' })
  await page.getByRole('separator', { name: 'Resize input pane' }).press('End')
  const box = await input.boundingBox()
  if (!box) throw new Error('Missing input pane')
  const x = box.x + box.width
  const y = box.y + box.height / 2
  await page.mouse.move(x, y)
  await page.mouse.down()
  await page.mouse.move(x - 64, y, { steps: 4 })
  await expect(editor).toHaveCSS('width', '484px')
  await expect(input).toHaveCSS('width', `${box.width - 64}px`)
  await page.mouse.move(x + 48, y, { steps: 4 })
  await page.mouse.up()
  await expect(editor).toHaveCSS('width', '372px')
  await expect(input).toHaveCSS('width', `${box.width + 48}px`)
  expect((await input.boundingBox())?.x).toBe(box.x)
  await divider.dblclick()
  await expect(editor).toHaveCSS('width', '420px')
  await expect(input).toHaveCSS('width', `${box.width}px`)
})

test('resize the expanded input pane independently of the sidebar', async ({ page, baseURL }) => {
  await open(page, baseURL, 'core.splitOut', 'Split Out', { field: 'items' })
  const input = page.getByRole('region', { name: 'Input', exact: true })
  const divider = page.getByRole('separator', { name: 'Resize input pane' })
  const expand = page.getByRole('button', { name: 'Expand node details' })
  await expand.click()
  await divider.hover()
  const box = await input.boundingBox()
  if (!box) throw new Error('Missing input pane')
  const initial = box.width
  const x = box.x + box.width
  const y = box.y + box.height / 2
  await page.mouse.move(x, y)
  await page.mouse.down()
  await page.mouse.move(x + 120, y, { steps: 4 })
  await page.mouse.up()
  await expect(input).toHaveCSS('width', `${initial + 120}px`)
  await divider.press('ArrowLeft')
  await expect(input).toHaveCSS('width', `${initial + 104}px`)
  await page.getByRole('button', { name: 'Restore sidebar' }).click()
  await expect(input).toHaveCSS('width', '280px')
  await expand.click()
  await expect(input).toHaveCSS('width', `${initial + 104}px`)
  await divider.dblclick()
  await expect(input).toHaveCSS('width', `${initial}px`)
  await page.getByRole('button', { name: 'Hide input' }).click()
  await expect(divider).toBeHidden()
  await page.getByRole('button', { name: 'Show input' }).click()
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(input).toBeVisible()
  await expect(divider).toBeHidden()
})

test('a viewer can expand a node without gaining edit controls', async ({ page, browser, baseURL }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  await open(page, baseURL, 'core.splitOut', 'Split Out', { field: 'products' })
  const transport = createTestTransport(baseURL)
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

test('optional plugin credential picker follows the HTTP grant without rewriting the draft', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_PLUGIN_DETAILS !== '1', 'Set E2E_PLUGIN_DETAILS=1 to build the WASM credential fixture')
  const runtime = process.env.E2E_RUNTIME
  if (!baseURL || !runtime) throw new Error('Missing fixture')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const plugins = createClient(PluginService, transport)
  const { plugin } = await plugins.uploadPlugin({
    component: readFileSync(join(runtime, 'network.wasm')),
    manifestJson: JSON.stringify({
      id: 'optional', version: '1.0.0', kinds: ['example.hello'], hosts: ['api.example.test'], http_credential: true,
    }),
  }, caller)
  const kind = plugin?.kinds[0]
  if (!plugin || !kind) throw new Error('Missing plugin descriptor')
  const activation = { package: plugin.package, version: plugin.version, enabled: true, hosts: plugin.requestedHosts }
  await plugins.setPluginActivation(activation, caller)
  const { credential } = await createClient(CredentialService, transport).createCredential({
    name: 'Optional HTTP fixture', type: 'httpBearer', fields: { origin: 'https://api.example.test', token: 'http-fixture' },
  }, caller)
  if (!credential) throw new Error('Missing HTTP credential')
  const node = await open(page, baseURL, kind, 'Hello Plugin', { greeting: 'Welcome' })
  const picker = page.locator('#edit-credential')
  await expect(page.locator('#edit-greeting')).toHaveValue('Welcome')
  await expect(picker).toHaveCount(0)
  await plugins.setPluginActivation({ ...activation, allowCredential: true }, caller)
  await page.reload()
  await node.dblclick()
  await expect(picker).toContainText('Anonymous')
  await expect(picker).not.toHaveAttribute('aria-required', 'true')
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await picker.press('Enter')
  await page.getByRole('option', { name: credential.name, exact: true }).press('Enter')
  await expect(picker).toContainText(credential.name)
  await picker.press('Enter')
  await page.getByRole('option', { name: 'Anonymous', exact: true }).press('Enter')
  await page.getByText('Edit as JSON').press('Enter')
  expect(JSON.parse(await page.getByLabel('Node configuration JSON', { exact: true }).inputValue()))
    .toEqual({ greeting: 'Welcome' })
})

test('expanded plugin credential picker keeps its selection', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_PLUGIN_DETAILS !== '1', 'Set E2E_PLUGIN_DETAILS=1 to build the WASM credential fixture')
  const runtime = process.env.E2E_RUNTIME
  if (!baseURL || !runtime) throw new Error('Missing fixture')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const plugins = createClient(PluginService, transport)
  const { plugin } = await plugins.uploadPlugin({
    component: readFileSync(join(runtime, 'network.wasm')),
    manifestJson: JSON.stringify({
      id: 'details', version: '1.0.0', kinds: ['example.hello'], hosts_from_credentials: true,
      credential_types: [{ id: 'token', label: 'Fixture token', expose: true,
        fields: [{ name: 'token', label: 'Token', secret: true, description: 'Use a token with read access.' }],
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
  await open(page, baseURL, kind, 'Hello Plugin', { exercise: 'inspect-config', credential: credential.id })
  await page.getByRole('button', { name: 'Expand node details' }).click()
  const picker = page.locator('#edit-credential')
  await expect(page.locator('.config .field').first().locator('label')).toHaveAttribute('for', 'edit-credential')
  await expect(picker).toContainText('Details fixture')
  await picker.click()
  await expect(page.getByRole('option', { name: 'Details fixture' })).toBeVisible()
  await page.keyboard.press('Escape')
  const dialog = page.getByRole('dialog', { name: /^(New|Edit) credential$/ })
  const testConnection = dialog.getByRole('button', { name: 'Test connection' })
  const saveCredential = dialog.getByRole('button', { name: 'Save credential' })
  await page.getByRole('button', { name: 'Create credential' }).press('Enter')
  await expect(dialog.locator('#credential-token')).toHaveAttribute('type', 'password')
  await expect(dialog.locator('#credential-token')).toHaveAccessibleDescription('Use a token with read access.')
  await expect(testConnection).toBeEnabled()
  await testConnection.press('Enter')
  await expect(dialog.locator('#credential-token-error')).toContainText('required')
  await expect(dialog.locator('#credential-token')).toHaveAttribute('aria-invalid', 'true')
  await page.keyboard.press('Escape')
  await expect(picker).toBeFocused()
  await expect(picker).toContainText('Details fixture')
  await page.getByRole('button', { name: 'Edit credential' }).press('Enter')
  // The dialog refreshes credential types and permissions on every open.
  await expect(testConnection).toBeEnabled()
  await expect(dialog.locator('#credential-token')).toHaveValue('')
  await dialog.locator('#credential-origin').fill('https://changed.example.test')
  await testConnection.press('Enter')
  await expect(dialog.locator('#credential-token-error')).toContainText('Re-enter')
  const source = dialog.getByRole('combobox', { name: 'Token source' })
  for (const name of ['Deployment alias', 'Secret manager']) {
    await source.press('Enter')
    await page.getByRole('option', { name, exact: true }).press('Enter')
    await expect(dialog.locator('#credential-token-error')).toContainText('Choose Stored in Wormation')
  }
  await source.press('Enter')
  await page.getByRole('option', { name: 'Stored in Wormation' }).press('Enter')
  await dialog.locator('#credential-token').fill('rotated-test-sentinel')
  await expect(saveCredential).toBeEnabled()
  await saveCredential.press('Enter')
  await expect(dialog).toHaveCount(0)
  await expect(picker).toBeFocused()
  const saved = (await createClient(CredentialService, transport).listCredentials({}, caller)).credentials
    .find(c => c.id === credential.id)
  expect(saved?.publicMeta.origin).toBe('https://changed.example.test')
  expect(JSON.stringify(saved)).not.toContain('rotated-test-sentinel')
  await page.getByRole('button', { name: 'Restore sidebar' }).click()
  await expect(picker).toContainText('Details fixture')
  await page.getByRole('button', { name: 'Create credential' }).press('Enter')
  await dialog.getByLabel('Name', { exact: true }).fill('New fixture')
  await dialog.locator('#credential-origin').fill('https://new.example.test')
  await dialog.locator('#credential-token').fill('created-test-sentinel')
  await expect(saveCredential).toBeEnabled()
  await saveCredential.press('Enter')
  await expect(dialog).toHaveCount(0)
  await expect(picker).toBeFocused()
  await expect(picker).toContainText('New fixture')
  const created = (await createClient(CredentialService, transport).listCredentials({}, caller)).credentials
    .find(c => c.name === 'New fixture')
  if (!created) throw new Error('Missing new credential')
  await page.getByText('Edit as JSON').press('Enter')
  const raw = await page.getByLabel('Node configuration JSON', { exact: true }).inputValue()
  expect(JSON.parse(raw)).toEqual({ exercise: 'inspect-config', credential: created.id })
  await page.getByRole('button', { name: 'Back to form' }).press('Enter')
  await page.getByRole('button', { name: 'Load input', exact: true }).press('Enter')
  const testNode = page.getByRole('button', { name: 'Test this node', exact: true })
  await expect(testNode).toBeEnabled()
  await testNode.press('Enter')
  await expect(page.getByRole('tabpanel', { name: 'Output', exact: true })).toContainText('inspect-config')
  const runs = createClient(RunService, transport)
  const flowId = new URL(page.url()).pathname.split('/').at(-1)
  const [tested] = (await runs.listRuns({ flowId }, caller)).runs
  if (!tested) throw new Error('Missing test run')
  const result = await runs.getNodeData({ runId: tested.id, nodeId: 'edit', side: DataSide.OUTPUT }, caller)
  // The WASM fixture returns exactly the config it received after the worker resolved the credential.
  expect(JSON.parse(result.itemsJson)).toEqual([{
    exercise: 'inspect-config',
    credential: { type: 'token', origin: 'https://new.example.test', url: 'https://new.example.test', fields: {} },
  }])
})

test('protected plugin target changes require fresh confirmation and support retirement', async ({ page, baseURL }) => {
  const path = process.env.E2E_PROTECTED_BUNDLE
  test.skip(!path, 'Build the protected guest and set E2E_PROTECTED_BUNDLE')
  if (!baseURL || !path) throw new Error('Missing fixture')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const plugins = createClient(PluginService, transport)
  const credentials = createClient(CredentialService, transport)
  const data: unknown = JSON.parse(readFileSync(path, 'utf8'))
  if (!data || typeof data !== 'object' || !('manifest' in data) || !('component' in data)
    || typeof data.component !== 'string') throw new Error('Invalid plugin bundle')
  const { plugin } = await plugins.uploadPlugin({
    manifestJson: JSON.stringify(data.manifest), component: Buffer.from(data.component, 'base64'),
  }, caller)
  const kind = plugin?.kinds.find(k => k.includes('.test.secret@'))
  if (!plugin || !kind) throw new Error('Missing protected kind')
  const { installation } = plugin
  await plugins.setPluginActivation({
    package: plugin.package, version: plugin.version, installation, enabled: true,
    allowCredential: true, hosts: plugin.requestedHosts,
    operations: [{ kind, operation: 'protected-input', approved: true }],
  }, caller)
  const baseUrl = 'https://git.example/sub'
  const auth = await credentials.createCredential({
    name: 'Dedicated Forgejo', type: 'forgejoApi', fields: { baseUrl, token: 'auth-canary-316' },
  }, caller)
  const input = await credentials.createCredential({
    name: 'Build secret', type: 'protectedValue', fields: { value: 'input-canary-316' },
  }, caller)
  const credential = auth.credential?.id
  const source = input.credential?.id
  if (!credential || !source) throw new Error('Missing protected references')
  const bind = (name: string) => plugins.approveProtectedBinding({
    installation, kind, credential, source, action: 'updateRepoSecret',
    target: { baseUrl, owner: 'team', repo: 'tools', name },
  }, caller)
  const first = await bind('FIRST_KEY')
  const second = await bind('SECOND_KEY')
  const node = await open(page, baseURL, kind, 'Protected secret', {
    credential, binding: first.id, confirm: first.id,
  })
  const target = page.locator('#edit-binding')
  const confirm = page.locator('#edit-confirm')
  await expect(target).toContainText('FIRST_KEY')
  await target.click()
  await page.getByRole('option', { name: /SECOND_KEY/ }).click()
  await expect(confirm).toHaveText('Select…')
  await confirm.click()
  await expect(page.getByRole('option', { name: /FIRST_KEY/ })).toHaveCount(0)
  await page.getByRole('option', { name: /SECOND_KEY/ }).click()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft*', exact: true })).toBeHidden()
  await page.reload()
  await node.dblclick()
  await expect(confirm).toContainText(second.id)
  await expect(page.locator('body')).not.toContainText('canary-316')
  await page.goto('/plugins')
  await page.getByRole('button', { name: 'Protected HTTP bindings' }).click()
  await page.getByText(`Binding: ${first.id}`, { exact: false }).locator('..').getByRole('button', { name: 'Retire' }).click()
  await page.getByRole('button', { name: 'Retire binding', exact: true }).click()
  await expect.poll(async () => (await plugins.listProtectedBindings({ installation }, caller)).bindings.map(b => b.id)).toEqual([second.id])
  // Model the durable state left by a worker that stopped after dispatch.
  const container = process.env.E2E_POSTGRES
  if (!container || !/^[0-9a-f-]{36}$/.test(second.id)) throw new Error('Missing isolated test database')
  execFileSync('docker', ['exec', container, 'psql', '-U', 'wormation', '-d', 'wormation', '-v', 'ON_ERROR_STOP=1',
    '-c', `UPDATE plugin_http_bindings SET state='uncertain' WHERE id='${second.id}'`])
  await page.getByRole('button', { name: 'Refresh bindings' }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'remote effect' })).toBeVisible()
  await page.getByRole('button', { name: 'Reconcile', exact: true }).click()
  await page.getByRole('button', { name: 'Reconciled, retire binding' }).click()
  await expect.poll(async () => (await plugins.listProtectedBindings({ installation }, caller)).bindings).toEqual([])
  await expect(page.locator('body')).not.toContainText('canary-316')
})

test('guided Forgejo operations preserve the connection and ignore hidden repositories', async ({ page, baseURL }) => {
  const path = process.env.E2E_FORGEJO_BUNDLE
  test.skip(!path, 'Set E2E_FORGEJO_BUNDLE to the local guided build')
  if (!baseURL || !path) throw new Error('Missing fixture')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const plugins = createClient(PluginService, transport)
  const data: unknown = JSON.parse(readFileSync(path, 'utf8'))
  if (!data || typeof data !== 'object' || !('manifest' in data) || !('component' in data)
    || typeof data.component !== 'string') throw new Error('Invalid plugin bundle')
  const { plugin } = await plugins.uploadPlugin({
    manifestJson: JSON.stringify(data.manifest), component: Buffer.from(data.component, 'base64'),
  }, caller)
  const kind = plugin?.kinds.find(name => name.includes('.forgejo.repository@'))
  if (!plugin || !kind) throw new Error('Missing Forgejo descriptor')
  await plugins.setPluginActivation({
    package: plugin.package, version: plugin.version, installation: plugin.installation,
    enabled: true, hosts: ['git.example.org'], allowCredential: true,
    operations: plugin.operations.filter(o => !o.operation.startsWith('lookup:')).map(o => ({ ...o, approved: true })),
  }, caller)
  const baseUrl = 'https://git.example.org/forge'
  const { credential } = await createClient(CredentialService, transport).createCredential({
    name: 'Guided account', type: 'forgejoApi', fields: { baseUrl, token: 'browser-forge' },
  }, caller)
  if (!credential) throw new Error('Missing fixture account')
  let lookups = 0
  page.on('request', request => { if (request.url().endsWith('/LookupPluginChoices')) lookups++ })
  const node = await open(page, baseURL, kind, 'Forgejo', {
    baseUrl, credential: credential.id, address: 'combined', repo: 'team/tools', resource: 'issues', operation: 'issues',
  })
  const choose = async (field: 'Resource' | 'Operation', label: string) => {
    const control = page.locator(`#edit-${field.toLowerCase()}`)
    await control.press('Enter')
    const query = page.getByLabel(`Search ${field}`, { exact: true })
    await expect(query).toBeFocused()
    await query.fill(label)
    await expect(page.getByRole('listbox').getByRole('option')).toHaveText([label])
    await query.press('ArrowDown')
    await query.press('Enter')
    await expect(control).toHaveText(label)
  }
  await page.locator('#edit-resource').press('Tab')
  await expect(page.locator('#edit-operation')).toBeFocused()
  await expect(page.locator('#edit-repo')).toHaveValue('team/tools')
  await expect(page.locator('#edit-issueType')).toBeVisible()
  await expect(page.locator('#edit-state')).toBeVisible()
  await choose('Operation', 'Create issue')
  await page.locator('#edit-title').fill('Review {{ $json.title }}')
  await expect(page.locator('#edit-description')).toBeVisible()
  await choose('Resource', 'Repositories')
  await choose('Operation', 'List my repositories')
  await expect(page.locator('#edit-repo')).toHaveCount(0)
  await page.getByRole('button', { name: 'Expand node details' }).click()
  await choose('Resource', 'Pull requests')
  await choose('Operation', 'List pull requests')
  await expect(page.locator('#edit-repo')).toHaveValue('team/tools')
  await choose('Resource', 'Actions')
  await choose('Operation', 'List workflow runs')
  await expect(page.locator('#edit-status')).toBeVisible()
  await choose('Resource', 'Releases')
  await choose('Operation', 'List release attachments')
  await page.locator('#edit-releaseId').fill('{{ $json.id }}')
  await choose('Resource', 'Code')
  await choose('Operation', 'Download repository file')
  await page.locator('#edit-filePath').fill('src/guide.md')
  await expect(page.getByRole('button', { name: 'Look up Branch, tag or commit' })).toBeVisible()
  await page.locator('#edit-address').click()
  await page.getByRole('option', { name: 'Owner and repository' }).click()
  await expect(page.getByText('The parent field is hidden.', { exact: false })).toBeVisible()
  await page.locator('#edit-owner').fill('team')
  await page.locator('#edit-repository').fill('tools')
  await page.getByRole('button', { name: 'Restore sidebar' }).click()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node.dblclick()
  await expect(page.locator('#edit-filePath')).toHaveValue('src/guide.md')
  await expect(page.getByText('Guided account', { exact: false }).first()).toBeVisible()
  expect(lookups).toBe(0)
})

test('dependent plugin choices in the sidebar and expanded inspector', async ({ page, baseURL }) => {
  const path = process.env.E2E_CHOICES_BUNDLE
  test.skip(!path, 'Build the choice fixture and set E2E_CHOICES_BUNDLE')
  if (!baseURL || !path) throw new Error('Missing fixture')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const plugins = createClient(PluginService, transport)
  const data: unknown = JSON.parse(readFileSync(path, 'utf8'))
  if (!data || typeof data !== 'object' || !('manifest' in data) || !('component' in data)
    || typeof data.component !== 'string') throw new Error('Invalid plugin bundle')
  const { plugin } = await plugins.uploadPlugin({
    manifestJson: JSON.stringify(data.manifest), component: Buffer.from(data.component, 'base64'),
  }, caller)
  const kind = plugin?.kinds[0]
  if (!plugin || !kind) throw new Error('Missing plugin descriptor')
  await plugins.setPluginActivation({
    package: plugin.package, version: plugin.version, installation: plugin.installation,
    enabled: true, hosts: plugin.requestedHosts, allowCredential: true,
    operations: [{ kind, operation: 'forgejo-api', approved: true }],
  }, caller)
  const { credential } = await createClient(CredentialService, transport).createCredential({
    name: 'Choice account', type: 'forgejoApi', fields: { baseUrl: 'https://choices.example/sub', token: 'browser-choice' },
  }, caller)
  if (!credential) throw new Error('Missing fixture account')
  const config = { resource: 'issues', operation: 'listIssues', repo: 'team/tools', branch: 'feature/a', credential: credential.id }
  let requests = 0
  page.on('request', request => { if (request.url().endsWith('/LookupPluginChoices')) requests++ })
  await expect(createClient(FlowService, transport).saveFlow({ flow: {
    name: 'Invalid choices', nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'edit', type: kind, configJson: JSON.stringify({ ...config, operation: 'listPulls' }) }],
    edges: [{ from: 'start', to: 'edit' }],
  } }, caller)).rejects.toThrow(/valid operation/)
  const node = await open(page, baseURL, kind, 'Choice fixture', config)
  const resource = page.locator('#edit-resource')
  const operation = page.locator('#edit-operation')
  await resource.press('Tab')
  await expect(operation).toBeFocused()
  await operation.press('Enter')
  const search = page.getByLabel('Search Operation', { exact: true })
  await search.fill('PR')
  await expect(page.getByText('No matching options')).toBeVisible()
  await search.press('Escape')
  await expect(operation).toHaveText('List issues')
  await resource.press('Enter')
  const query = page.getByLabel('Search Resource', { exact: true })
  await query.fill('pull')
  await query.press('ArrowDown')
  await query.press('Enter')
  await expect(operation).toHaveText('Select…')
  await expect(page.locator('#edit-branch')).toHaveValue('feature/a')
  await page.getByRole('button', { name: 'Expand node details' }).press('Enter')
  await operation.press('Enter')
  await expect(search).toHaveValue('')
  await search.fill('PR list')
  await search.press('ArrowDown')
  await search.press('Enter')
  await expect(operation).toHaveText('List pull requests')
  expect(requests).toBe(0)
  const lookup = page.getByRole('button', { name: 'Look up Branch', exact: true })
  await lookup.click()
  await expect(page.getByRole('alert').filter({ hasText: 'lookup approval' })).toBeVisible()
  await page.locator('#edit-branch').fill('manual')
  await page.locator('#edit-repo').fill('team/other')
  await expect(page.locator('#edit-branch')).toHaveValue('manual')
  await expect(page.getByText('Check this value against the new selection.')).toBeVisible()
  await page.getByRole('button', { name: 'Restore sidebar' }).click()
  // Keep the worker's network isolated. Exercise delayed browser replies and
  // paging here; choices.py checks the real worker and authorization paths.
  let release: () => void = () => {}
  const gate = new Promise<void>(resolve => { release = resolve })
  let pageNumber = 0
  await page.route('**/LookupPluginChoices', async route => {
    const index = ++pageNumber
    if (index === 1) await gate
    const value = index === 1 ? 'stale' : index === 2 ? 'main' : 'feature/b'
    const response = create(LookupPluginChoicesResponseSchema, {
      choices: [{ value, label: value }], continuation: index === 2 ? 'next' : '',
    })
    await grpcSuccess(route, toBinary(LookupPluginChoicesResponseSchema, response))
  })
  await lookup.click()
  await expect.poll(() => pageNumber).toBe(1)
  await page.locator('#edit-repo').fill('team/tools')
  release()
  await lookup.click()
  await page.getByRole('button', { name: 'Next page' }).click()
  await expect(page.getByRole('button', { name: 'stale' })).toHaveCount(0)
  await page.getByRole('button', { name: 'feature/b' }).click()
  await expect(page.locator('#edit-branch')).toHaveValue('feature/b')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft*', exact: true })).toBeHidden()
  await page.reload()
  await node.dblclick()
  await expect(operation).toHaveText('List pull requests')
  await expect(page.locator('#edit-branch')).toHaveValue('feature/b')
  expect(requests).toBe(4)
  const project = plugin.kinds[1]
  if (!project) throw new Error('Missing declared choices fixture')
  const { credential: bearer } = await createClient(CredentialService, transport).createCredential({
    name: 'Projects', type: 'httpBearer', fields: { origin: 'https://projects.example', token: 'browser-choice' },
  }, caller)
  if (!bearer) throw new Error('Missing project account')
  await page.unroute('**/LookupPluginChoices')
  await page.context().clearCookies()
  const projectNode = await open(page, baseURL, project, 'Project fixture', { credential: bearer.id, project: 'abc' })
  await page.locator('#edit-project').fill('')
  await expect(page.getByText('Choose Project first.')).toBeVisible()
  await page.locator('#edit-project').fill('abc')
  await page.locator('#edit-group').fill('books')
  const entry = page.getByRole('button', { name: 'Look up Entry' })
  await entry.press('Enter')
  await expect(page.getByRole('alert').filter({ hasText: 'lookup approval' })).toBeVisible()
  await page.getByRole('button', { name: 'Expand node details' }).press('Enter')
  await page.route('**/LookupPluginChoices', async route => {
    const response = create(LookupPluginChoicesResponseSchema, {
      choices: [{ value: '42', label: '<b>Notes</b>', detail: 'en' }], truncated: true, skipped: 2,
    })
    await grpcSuccess(route, toBinary(LookupPluginChoicesResponseSchema, response))
  })
  await page.getByRole('button', { name: 'Refresh', exact: true }).press('Enter')
  await expect(page.getByText(/2 skipped/)).toBeVisible()
  await expect(page.getByText(/Narrow your search/)).toBeVisible()
  await page.getByRole('button', { name: '<b>Notes</b> · en · 42' }).press('Enter')
  await expect(page.locator('#edit-entry')).toHaveValue('42')
  await expect(page.getByText('<b>Notes</b>', { exact: true })).toBeVisible()
  await page.locator('#edit-group').fill('articles')
  await expect(page.getByText('Check this value against the new selection.')).toBeVisible()
  await page.getByRole('button', { name: 'Restore sidebar' }).click()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft*', exact: true })).toBeHidden()
  await page.reload()
  await projectNode.dblclick()
  await expect(page.locator('#edit-entry')).toHaveValue('42')
  await expect(page.getByText('<b>Notes</b>')).toHaveCount(0)
  expect(requests).toBe(6)
})

// Pass locally packed github.wormation-plugin and gitlab.wormation-plugin in one directory.
for (const service of ['github', 'gitlab']) {
  test(`keyboard plugin form: ${service} list and create issues`, async ({ page, baseURL }) => {
    const root = process.env.E2E_PLUGIN_FORMS
    test.skip(!root, 'Set E2E_PLUGIN_FORMS to the directory containing both bundles')
    test.setTimeout(90_000)
    if (!root || !baseURL) throw new Error('Missing fixture')
    const github = service === 'github'
    const transport = createTestTransport(baseURL)
    const { token } = await createClient(AuthService, transport).login(account)
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const plugins = createClient(PluginService, transport)
    const data: unknown = JSON.parse(readFileSync(join(root, `${service}.wormation-plugin`), 'utf8'))
    if (!data || typeof data !== 'object' || !('manifest' in data) || !('component' in data)
      || typeof data.component !== 'string') throw new Error('Invalid plugin bundle')
    const { plugin } = await plugins.uploadPlugin({
      manifestJson: JSON.stringify(data.manifest), component: Buffer.from(data.component, 'base64'),
    }, caller)
    const kind = plugin?.kinds.find(k => k.includes(github ? '.github.repository@' : '.gitlab.issues@'))
    const type = plugin?.credentialRequests[0]?.id
    if (!plugin || !type || !kind) throw new Error('Missing plugin descriptor')
    await plugins.setPluginActivation({
      package: plugin.package, version: plugin.version, installation: plugin.installation, enabled: true,
      approvedTypes: [type], hosts: [github ? 'api.github.com' : 'gitlab.com'], acknowledgeUnsigned: true,
    }, caller)
    const fields: Record<string, string> = { token: 'plugin-test-sentinel' }
    if (!github) fields.origin = 'https://gitlab.com'
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: `${service} fixture`, type, fields,
    }, caller)
    if (!credential) throw new Error('Missing account')
    const target = github ? { owner: 'demo', repository: 'sample' } : { project: 'demo/sample' }
    await page.emulateMedia({ colorScheme: 'light' })
    const node = await open(page, baseURL, kind, github ? 'GitHub' : 'GitLab Issues', {
      operation: 'issues', credential: credential.id, ...target,
    })
    await expect(page.locator('html')).toHaveAttribute('data-scheme', 'default-light')
    const picker = page.locator('#edit-credential')
    const operation = page.locator('#edit-operation')
    await expect(picker).toContainText(credential.name)
    await expect(picker).toHaveAttribute('aria-required', 'true')
    await picker.press('Tab')
    await page.keyboard.press('Tab')
    await page.keyboard.press('Tab')
    const resource = page.locator('#edit-resource')
    if (github) {
      await expect(resource).toBeFocused()
      await page.keyboard.press('Tab')
    }
    await expect(operation).toBeFocused()
    await expect(operation).toHaveCSS('box-shadow', /.+rgb.+/)
    const testNode = page.getByRole('button', { name: 'Test this node', exact: true })
    await page.getByRole('button', { name: 'Load input', exact: true }).press('Enter')
    // The worker compiles a newly installed plugin before its first run.
    await expect(testNode).toBeEnabled({ timeout: 45_000 })
    const input = page.locator(github ? '#edit-owner' : '#edit-project')
    await input.fill('')
    await input.press('Tab')
    await expect(input).toHaveAttribute('aria-invalid', 'true')
    await expect(input).toHaveAccessibleDescription(/is required\./)
    await page.getByRole('tab', { name: 'Settings' }).press('Enter')
    await testNode.press('Enter')
    await expect(input).toBeFocused()
    await input.fill(github ? 'demo' : 'demo/sample')
    for (const [i, value] of ['bug', 'ui'].entries()) {
      await page.getByRole('button', { name: 'Add Query parameters' }).press('Enter')
      await page.getByRole('textbox', { name: `Name ${i + 1}` }).fill('labels')
      await page.getByRole('textbox', { name: `Value ${i + 1}` }).fill(value)
    }
    await page.getByRole('button', { name: 'Expand node details' }).press('Enter')
    await page.emulateMedia({ colorScheme: 'dark' })
    await expect(page.locator('html')).toHaveClass(/dark/)
    const pick = async (field: typeof operation, label: string, text: string) => {
      await field.press('Enter')
      const search = page.getByLabel(`Search ${label}`, { exact: true })
      await search.fill(text)
      await search.press('Enter')
    }
    if (github) {
      await pick(resource, 'Resource', 'PR')
      await expect(resource).toHaveText('Pull requests')
      await expect(operation).toHaveText('Select…')
      await pick(operation, 'Operation', 'PR reviews')
      await expect(operation).toHaveText('List reviews')
      await expect(page.locator('#edit-number')).toBeVisible()
      await expect(input).toHaveValue('demo')
      await expect(page.locator('#edit-repository')).toHaveValue('sample')
      await expect(picker).toContainText(credential.name)
      await pick(resource, 'Resource', 'issues')
      await expect(operation).toHaveText('Select…')
    }
    await pick(operation, 'Operation', 'Create issue')
    await expect(operation).toHaveText(/Create issue$/)
    const body = page.locator('#edit-body')
    await body.fill('{"title":"Test"}')
    await expect(picker).toContainText(credential.name)
    await pick(operation, 'Operation', 'List issues')
    await expect(operation).toHaveText(/List issues$/)
    await expect(body).toHaveCount(0)
    await expect(input).toHaveValue(github ? 'demo' : 'demo/sample')
    await page.getByRole('button', { name: 'Restore sidebar' }).press('Enter')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).press('Enter')
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    const system = createClient(SystemService, transport)
    const { scheme } = await system.createCustomColorScheme({
      name: `${service} form`, mode: ColorSchemeMode.DARK,
      tokens: { ...presets['default-dark'], ring: '#ffac61' },
    }, caller)
    if (!scheme) throw new Error('Missing custom color scheme')
    await page.evaluate(id => localStorage.setItem('rustmation.appearance', JSON.stringify({
      mode: 'dark', darkScheme: `custom-${id}`,
    })), scheme.id)
    await page.reload()
    await expect(page.locator('html')).toHaveAttribute('data-scheme', `custom-${scheme.id}`)
    await node.dblclick()
    await expect(picker).toContainText(credential.name)
    await expect(operation).toHaveCSS('--scheme-ring', '#ffac61')
    await system.deleteCustomColorScheme({ id: scheme.id }, caller)
    await page.getByText('Edit as JSON').press('Enter')
    const raw = await page.getByLabel('Node configuration JSON', { exact: true }).inputValue()
    expect(raw).not.toContain('plugin-test-sentinel')
    expect(JSON.parse(raw)).toMatchObject({
      credential: credential.id, ...(github ? { resource: 'issues' } : {}), operation: 'issues', ...target, body: '{"title":"Test"}',
      query: [{ name: 'labels', value: 'bug' }, { name: 'labels', value: 'ui' }],
    })
  })
}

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
  const dialog = page.getByRole('dialog', { name: 'Map Fields' }).filter({ hasText: 'Apply mapping' })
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
  const details = page.getByRole('dialog', { name: 'Map Fields' })
  await expect(details.getByText('Edit field mapping')).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(details).toBeHidden()
})

function requireCode() {
  if (process.env.CI && !process.env.E2E_CODE_COMPONENT) throw Error('CI requires the Code component')
  test.skip(!process.env.E2E_CODE_COMPONENT, 'Build just plugin-code and set E2E_CODE_COMPONENT')
}

function bookmarkScript() {
  const script = bookmarkBundle.flows[0]?.definition.nodes.find(node => node.id === 'validateId')?.config.source
  if (!script) throw Error('Missing bookmark validator')
  return script
}

test('Code reads pinned fields and tests a saved JavaScript draft', async ({ page, baseURL }) => {
  requireCode()
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: 'Code input',
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'sample', type: 'core.noop', x: 240, pinDataJson: '{"main":[{"bookmark_id":1484}]}' },
      { id: 'validateId', type: 'core.code', x: 480, configJson: '{"mode":"all","source":"return items;"}' },
    ],
    edges: [{ from: 'start', to: 'sample' }, { from: 'sample', to: 'validateId' }],
  } }, caller)
  if (!flow) throw Error('Missing Code flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const tile = page.locator('.rm-node').filter({ hasText: 'Code' }).locator('.node-tile')
  await tile.dblclick()
  await page.getByRole('button', { name: 'Preview upgrade to v2' }).click()
  await expect(page.getByText(/A URL such as/)).toContainText('/bookmarks/1543/')
  await page.getByRole('button', { name: 'Upgrade draft' }).click()
  await expect(page.getByText(/^Fields from /)).toBeVisible()
  const inline = page.locator('.cm-content[aria-label="JavaScript"]')
  await inline.press('ControlOrMeta+a')
  await page.keyboard.insertText('return items[0].')
  await inline.press('Control+Space')
  await page.getByRole('option', { name: /bookmark_id/ }).click()
  await expect(inline).toHaveText('return items[0].bookmark_id')
  await page.getByRole('button', { name: 'Expand editor' }).click()
  const dialog = page.getByRole('dialog', { name: 'JavaScript' })
  await dialog.locator('.cm-content').press('ControlOrMeta+a')
  await page.keyboard.insertText(bookmarkScript())
  await dialog.getByRole('button', { name: 'Apply', exact: true }).click()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await tile.dblclick()
  await expect(inline).toContainText('(\\.0+)?')
  const testNode = page.getByRole('button', { name: 'Test this node', exact: true })
  await testNode.click()
  await expect(page.getByRole('tabpanel', { name: 'Output', exact: true })).toContainText('1484')
  await page.getByRole('tab', { name: 'Parameters' }).click()
  await page.getByRole('combobox', { name: 'Mode', exact: true }).click()
  await page.getByRole('option', { name: 'Each item', exact: true }).click()
  await expect(inline).toContainText('bookmarkId')
  await testNode.click()
  await expect(page.getByText(/Each item: item 0 must return an object/).first()).toBeVisible()
})

test('Code help, completion and checks follow the mode', async ({ page, browser, baseURL }) => {
  requireCode()
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: 'Code modes',
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'sample', type: 'core.noop', x: 240, pinDataJson: '{"main":[{"customer":"Ada","total":3},{"customer":"Lin","total":4}]}' },
      { id: 'script', type: 'core.code', behaviorVersion: 2, x: 480, configJson: '{"mode":"all","source":"return items;"}' },
    ],
    edges: [{ from: 'start', to: 'sample' }, { from: 'sample', to: 'script' }],
  } }, caller)
  if (!flow) throw Error('Missing Code flow')
  async function signIn(target: Page, email: string) {
    await target.goto(`/flows/${flow?.id}`)
    await target.getByLabel('Email', { exact: true }).fill(email)
    await target.getByLabel('Password', { exact: true }).fill(account.password)
    await target.getByRole('button', { name: 'Sign in', exact: true }).click()
    await target.locator('.rm-node').filter({ hasText: 'Code' }).locator('.node-tile').dblclick()
  }
  await signIn(page, account.email)
  const inline = page.locator('.cm-content[aria-label="JavaScript"]')
  const dialog = page.getByRole('dialog', { name: 'JavaScript' })
  const expanded = dialog.locator('.cm-content')
  const mode = page.getByRole('combobox', { name: 'Mode', exact: true })
  const write = async (editor: typeof inline, text: string) => {
    await editor.press('ControlOrMeta+a')
    await page.keyboard.insertText(text)
  }

  await expect(inline).toHaveAccessibleDescription('Runs once · items is an array · return an array of objects')
  await expect(page.getByText(/^Fields from /)).toBeVisible()
  await write(inline, 'return items.map(item => ({ label: item. }));')
  for (let i = 0; i < 5; i++) await inline.press('ArrowLeft')
  await inline.press('Control+Space')
  await expect(page.getByRole('option', { name: /customer/ })).toBeVisible()
  await expect(page.getByRole('option', { name: /Ada/ })).toHaveCount(0)
  await page.keyboard.type('cust')
  await expect(page.getByRole('option')).toHaveCount(1)
  // CodeMirror ignores accepting a list that has only just appeared.
  await expect(async () => {
    await inline.press('Tab')
    await expect(inline).toContainText('item.customer', { timeout: 200 })
  }).toPass()
  await expect(inline).toHaveText('return items.map(item => ({ label: item.customer }));')
  // Without a suggestion, Tab leaves the inspector's editor.
  await inline.press('Tab')
  await expect(inline).not.toBeFocused()

  // A failed test links to the line shown in the editor.
  await write(inline, 'const first = items[0];\nreturn first.missing.name;')
  const testNode = page.getByRole('button', { name: 'Test this node', exact: true })
  await testNode.click()
  await page.getByRole('button', { name: 'Go to line 2' }).click()
  await expect(inline).toBeFocused()
  await expect(page.locator('.cm-activeLine')).toHaveText('return first.missing.name;')
  await page.keyboard.type(' ')
  await expect(page.getByRole('button', { name: 'Go to line 2' })).toHaveCount(0)

  // A diagnostic switches the mode and keeps the script.
  const format = page.getByRole('button', { name: 'Format code', exact: true })
  const calls: string[] = []
  page.on('request', request => {
    const path = new URL(request.url()).pathname
    if (/\/(StartRun|Chat|SaveFlow)$/.test(path)) calls.push(path)
  })
  const each = 'return { label: $json.customer, position: $index + 1 };'
  await write(inline, 'return {label:$json.customer,position:$index+1}')
  await format.press('Enter')
  await expect(inline).toHaveText(each)
  await expect(inline).toBeFocused()
  await expect(page.locator('.cm-lint-marker').first()).toBeVisible()
  await inline.press('F8')
  await page.getByRole('button', { name: /Switch to Each item/ }).first().click()
  await expect(mode).toHaveText('Each item')
  await expect(inline).toHaveText(each)
  await expect(inline).toHaveAccessibleDescription(/^Runs once per item/)
  await expect(page.locator('.cm-lint-marker')).toHaveCount(0)

  // The expanded draft holds mode and script until Apply.
  const opener = page.getByRole('button', { name: 'Expand editor' })
  const all = 'return [{ count: items.length }];'
  for (const action of ['Cancel', 'Apply']) {
    await opener.click()
    await dialog.getByRole('button', { name: 'All items' }).click()
    await write(expanded, 'return [{count:items.length}]')
    await dialog.getByRole('button', { name: 'Format code' }).click()
    await expect(expanded).toHaveText(all)
    await expect(expanded).toBeFocused()
    await expanded.press('Home')
    await expanded.press('Tab')
    await expect(expanded).toHaveText(/^\s+return/)
    await expanded.press('Shift+Tab')
    await expanded.press('ControlOrMeta+f')
    await expect(dialog.locator('.cm-search')).toBeVisible()
    await page.keyboard.press('Escape')
    await expect(dialog.locator('.cm-search')).toHaveCount(0)
    await dialog.getByRole('button', { name: action, exact: true }).click()
    await expect(expanded).toHaveCount(0)
    await expect(mode).toHaveText(action === 'Apply' ? 'All items' : 'Each item')
    await expect(inline).toHaveText(action === 'Apply' ? all : each)
  }
  expect(calls).toEqual([])
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()

  const team = createClient(TeamService, transport)
  const email = 'code-viewer@example.test'
  const invitation = await team.invite({ email, role: 'viewer' }, caller)
  await team.redeemInvitation({ token: invitation.token, displayName: 'Code viewer', password: account.password })
  const viewer = await browser.newPage()
  try {
    await signIn(viewer, email)
    const source = viewer.locator('.cm-content[aria-label="JavaScript"]')
    await expect(source).toHaveText('return [{ count: items.length }];')
    await expect(source).not.toBeEditable()
    await expect(viewer.locator('.cm-lineNumbers')).toBeVisible()
    await expect(viewer.getByRole('button', { name: 'Examples' })).toHaveCount(0)
    await expect(viewer.getByRole('button', { name: 'Format code' })).toHaveCount(0)
    await source.press('ControlOrMeta+f')
    await expect(viewer.locator('.cm-search')).toBeVisible()
  } finally {
    await viewer.close()
  }

  // Choose an example with the keyboard, then check a narrow page and both themes.
  await page.reload()
  await page.locator('.rm-node').filter({ hasText: 'Code' }).locator('.node-tile').dblclick()
  await expect(inline).toHaveText(all)
  await page.getByRole('button', { name: 'Examples' }).press('Enter')
  await page.getByRole('menuitem', { name: /Remove empty items/ }).press('Enter')
  await expect(inline).toBeFocused()
  await expect(inline).toContainText('// Remove empty items:')
  await page.getByRole('button', { name: 'Reference' }).click()
  await expect(page.getByRole('region', { name: 'Code reference' })).toBeVisible()
  await page.getByRole('button', { name: 'Collapse node palette' }).click()
  await page.getByRole('button', { name: 'Hide input', exact: true }).click()
  await page.setViewportSize({ width: 390, height: 844 })
  await expect.poll(() => inline.evaluate(e => e.getBoundingClientRect().right <= innerWidth)).toBe(true)
  await format.click()
  await expect(inline).toBeFocused()
  await page.setViewportSize({ width: 1280, height: 900 })
  const background = () => page.locator('.cm-gutters').evaluate(e => getComputedStyle(e).backgroundColor)
  await page.emulateMedia({ colorScheme: 'light' })
  await expect(format).toBeVisible()
  const light = await background()
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect.poll(background).not.toBe(light)
  await expect(format).toBeVisible()
  await testNode.click()
  await expect(page.getByRole('tabpanel', { name: 'Output', exact: true })).toContainText('count')
})

test('AI Assistant fixes a Code script after review', async ({ page, baseURL }) => {
  requireCode()
  const requests: string[] = []
  const fixed = 'return { label: $json.customer, position: $index + 1 };'
  const provider = createServer(async (request, response) => {
    let raw = ''
    for await (const chunk of request) raw += chunk
    requests.push(raw)
    response.writeHead(200, { 'Content-Type': 'application/json' })
    const content = JSON.stringify({ answer: 'Reads the current item.', code: fixed })
    response.end(JSON.stringify({ choices: [{ message: { content } }], usage: { prompt_tokens: 8, completion_tokens: 4 } }))
  })
  await new Promise<void>((resolve) => provider.listen(0, '127.0.0.1', resolve))
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const assistant = createClient(AssistantService, transport)
  try {
    const address = provider.address()
    if (typeof address !== 'object' || !address) throw Error('Missing provider address')
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: 'Code assistant provider', type: 'openAiApi',
      fields: { apiKey: 'fixture-only', baseUrl: `http://127.0.0.1:${address.port}/v1` },
    }, caller)
    await assistant.saveAssistantSettings({ settings: { enabled: true, credentialId: credential?.id, model: 'fixture' } }, caller)
    const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
      name: 'Code assistant',
      nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'sample', type: 'core.noop', x: 240, pinDataJson: '{"main":[{"customer":"private-value"}]}' },
        { id: 'script', type: 'core.code', behaviorVersion: 2, x: 480, configJson: '{"mode":"each","source":"return $json.customer.missing.name;"}' },
      ],
      edges: [{ from: 'start', to: 'sample' }, { from: 'sample', to: 'script' }],
    } }, caller)
    await page.goto(`/flows/${flow?.id}`)
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.locator('.rm-node').filter({ hasText: 'Code' }).locator('.node-tile').dblclick()
    const inline = page.locator('.cm-content[aria-label="JavaScript"]')
    const testNode = page.getByRole('button', { name: 'Test this node', exact: true })
    await testNode.click()
    await expect(page.getByRole('button', { name: 'Go to line 1' })).toBeVisible()
    await page.getByRole('button', { name: 'AI Assistant', exact: true }).click()
    const panel = page.getByRole('region', { name: 'AI Assistant' })
    await panel.getByRole('button', { name: 'Fix', exact: true }).click()
    await expect(panel.getByText('customer (string)')).toBeVisible()
    await expect(panel.getByText('Includes the error of your last test.')).toBeVisible()
    await panel.getByRole('button', { name: 'Ask', exact: true }).click()
    await expect(panel.getByRole('region', { name: 'Suggested script' })).toHaveText(fixed)
    await expect(inline).toHaveText('return $json.customer.missing.name;')
    expect(requests).toHaveLength(1)
    expect(requests[0]).toContain('customer (string)')
    expect(requests[0]).toContain('unknown at :1:')
    expect(requests[0]).toMatch(/mode\W+each/)
    expect(requests[0]).not.toContain('private-value')
    await panel.getByRole('button', { name: 'Use script' }).click()
    await expect(inline).toHaveText(fixed)
    await inline.press('ControlOrMeta+z')
    await expect(inline).toHaveText('return $json.customer.missing.name;')
    await inline.press('ControlOrMeta+Shift+z')
    await expect(inline).toHaveText(fixed)
    await testNode.click()
    await expect(page.getByRole('tabpanel', { name: 'Output', exact: true })).toContainText('position')
  } finally {
    await assistant.saveAssistantSettings({ settings: { enabled: false } }, caller)
    provider.close()
  }
})

test('Code and Number produce exact bookmark request paths after persistence', async ({ baseURL }) => {
  requireCode()
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const runs = createClient(RunService, transport)
  const flows = createClient(FlowService, transport)
  const { flowIds: [id] } = await createClient(VersionService, transport).importBundle({
    bundleJson: JSON.stringify(bookmarkBundle),
  }, caller)
  const { flow: draft } = await flows.getFlow({ id }, caller)
  if (!draft) throw Error('Missing imported bookmark flow')
  const imported = await runs.startRun({ flowId: id, draft, inputJson: '[{"bookmark_id":1484}]' }, caller)
  await expect.poll(async () => (await runs.getRun({ runId: imported.runId }, caller)).state?.run?.status).toBe('succeeded')
  const result = await runs.getNodeData({ runId: imported.runId, nodeId: 'result', side: DataSide.OUTPUT }, caller)
  expect(JSON.parse(result.itemsJson)).toEqual([{ id: 1484, url: 'https://bookmarks.example.test/api/bookmarks/1484/' }])

  const replace = { keepOnlySet: true, assignments: [
    { name: 'id', value: '999', type: 'json' },
    { name: 'validated', value: "{{ $('validateId').item.id }}" },
    { name: 'label', value: "Bookmark {{ $('validateId').item.id }}" },
  ] }
  for (const [mode, config] of Object.entries({
    all: { mode: 'all', source: bookmarkScript() },
    each: { mode: 'each', source: 'return {id:Number($json.bookmark_id)};' },
    number: { assignments: [{ name: 'id', type: 'number', value: '{{ $json.bookmark_id }}' }] },
    empty: { mode: 'all', source: 'return [];' },
  })) {
    const { flow } = await flows.saveFlow({ flow: {
      name: `Bookmark request ${mode}`,
      nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'validateId', type: mode === 'number' ? 'core.set' : 'core.code', behaviorVersion: 2, configJson: JSON.stringify(config) },
        mode === 'empty'
          ? { id: 'replace', type: 'core.code', behaviorVersion: 2, configJson: JSON.stringify({ source: "throw Error('must skip');" }) }
          : { id: 'replace', type: 'core.set', configJson: JSON.stringify(replace) },
        { id: 'request', type: 'core.http', behaviorVersion: 2, configJson: JSON.stringify({
          url: "http://127.0.0.1:18382/api/bookmarks/{{ $('validateId').item.id }}/",
        }) },
      ],
      edges: [
        { from: 'start', to: 'validateId' }, { from: 'validateId', to: 'replace' }, { from: 'replace', to: 'request' },
        // Two items reach replace, but only one came from validateId.
        ...(mode === 'all' ? [{ from: 'start', to: 'replace' }] : []),
      ],
    } }, caller)
    if (!flow) throw Error('Missing request flow')
    const ids = mode === 'all' ? [1543] : [1543, 1484]
    const inputJson = JSON.stringify(ids.map(id => ({ bookmark_id: mode === 'number' ? String(id) : id })))
    const { runId } = await runs.startRun({ flowId: flow.id, draft: flow, inputJson }, caller)
    const state = async () => (await runs.getRun({ runId }, caller)).state
    await expect.poll(async () => (await state())?.run?.status).toBe('succeeded')
    if (mode === 'empty') {
      expect((await state())?.nodes.find(n => n.nodeId === 'replace')?.status).toBe('skipped')
      continue
    }
    const output = async (nodeId: string) => (await runs.getNodeData({ runId, nodeId, side: DataSide.OUTPUT }, caller)).itemsJson
    const produced = await output('validateId')
    expect(produced).not.toContain('.0')
    expect(JSON.parse(produced)).toMatchObject(ids.map(id => ({ id })))
    const expected = mode === 'all' ? [1543, 1543] : ids
    expect(JSON.parse(await output('replace'))).toEqual(expected.map(id => ({ id: 999, validated: id, label: `Bookmark ${id}` })))
    expect(JSON.parse(await output('request'))).toEqual(expected.map(id => ({ path: `/api/bookmarks/${id}/` })))
  }
})

for (const code of [true, false]) test(`keyboard draft and reload: ${code ? 'Code' : 'JSON'}`, async ({ page, baseURL }) => {
  if (code) requireCode()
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
