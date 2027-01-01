import { readFileSync } from 'node:fs'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { createTestTransport } from './transport'

// Google Calendar 0.2.0 and 0.3.0. Nothing contacts Google.
// E2E_CALENDAR_OLD=/path/0.2.0 E2E_CALENDAR_NEW=/path/0.3.0 just test-e2e plugin-oauth-reuse.spec.ts
test('review added OAuth routes in capabilities and in the editor', async ({ page, baseURL }) => {
  const { E2E_CALENDAR_OLD: older, E2E_CALENDAR_NEW: newer } = process.env
  test.skip(!older || !newer, 'Set E2E_CALENDAR_OLD and E2E_CALENDAR_NEW to plugin bundles')
  if (!baseURL || !older || !newer) throw new Error('Missing fixture')
  page.setDefaultTimeout(15000)
  const transport = createTestTransport(baseURL)
  const login = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(login)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const plugins = createClient(PluginService, transport)
  const credentials = createClient(CredentialService, transport)
  const flows = createClient(FlowService, transport)
  const install = async (path: string) => {
    const bundle: { manifest: unknown, component: string } = JSON.parse(readFileSync(path, 'utf8'))
    const { plugin } = await plugins.uploadPlugin({
      component: Buffer.from(bundle.component, 'base64'), manifestJson: JSON.stringify(bundle.manifest),
    }, caller)
    const type = plugin?.credentialRequests[0]?.id
    const kind = plugin?.kinds[0]
    if (!plugin || !type || !kind) throw new Error('Missing plugin')
    await plugins.setPluginActivation({
      package: plugin.package, version: plugin.version, installation: plugin.installation, enabled: true,
      hosts: plugin.requestedHosts, approvedTypes: [type],
    }, caller)
    return { plugin, type, kind }
  }
  const source = await install(older)
  const accounts: string[] = []
  for (const access of ['read', 'edit']) {
    const { credential } = await credentials.createCredential({ type: source.type, name: `Team ${access}`,
      fields: { access, client_id: 'fixture', client_secret: 'sentinel' } }, caller)
    if (!credential) throw new Error('Missing credential')
    accounts.push(credential.id)
  }
  const window = { calendarId: 'primary', credential: accounts[1] }
  const configs = [
    { ...window, operation: 'list', timeMin: '{{ $json.start }}', timeMax: '{{ $json.end }}' },
    { ...window, operation: 'create', summary: '{{ $json.title }}', start: '{{ $json.start }}', end: '{{ $json.end }}' },
  ]
  const nodes = [{ id: 'start', type: 'trigger.start', configJson: '{}' }, ...['list', 'create'].map((id, i) => ({
    id, type: source.kind, configJson: JSON.stringify(configs[i]),
  }))]
  const { flow } = await flows.saveFlow({ flow: { name: 'Calendar', enabled: true, nodes,
    edges: [{ from: 'start', to: 'list' }, { from: 'start', to: 'create' }] } }, caller)
  if (!flow) throw new Error('Missing flow')
  const target = await install(newer)
  const linked = async () => (await plugins.listPluginCredentials({ package: target.plugin.package, version: target.plugin.version }, caller))
    .candidates.filter(c => c.linked).map(c => c.name)

  await page.goto('/admin/settings/plugins')
  await page.getByLabel('Email', { exact: true }).fill(login.email)
  await page.getByLabel('Password', { exact: true }).fill(login.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator(`#installation-${target.plugin.installation}`).getByRole('button', { name: 'Manage capabilities' }).click()
  const dialog = page.getByRole('dialog')
  const save = dialog.getByRole('button', { name: 'Save capabilities' })
  await dialog.getByRole('checkbox', { name: /^Team read/ }).check()
  await expect(dialog.getByRole('checkbox', { name: /Allow this additional HTTP access/ })).toHaveCount(0)
  await expect(dialog.getByText('DELETE /calendar/v3/calendars', { exact: true })).toBeVisible()
  await dialog.getByRole('checkbox', { name: /^I trust this unsigned version/ }).check()
  await expect(save).toBeEnabled()
  await dialog.getByRole('checkbox', { name: /^Team edit/ }).check()
  await expect(save).toBeDisabled()
  // Declining the expansion still links the read-only account.
  await dialog.getByRole('checkbox', { name: /^Team edit/ }).uncheck()
  await save.click()
  await expect(dialog).toBeHidden()
  expect(await linked()).toEqual(['Team read'])

  await page.goto(`/flows/${flow.id}`)
  await page.getByRole('button', { name: /Review plugin upgrades/ }).click()
  const review = page.getByRole('dialog')
  await review.getByRole('checkbox', { name: /list/ }).check()
  await review.getByRole('checkbox', { name: /create/ }).check()
  await review.getByRole('button', { name: 'Review selection' }).click()
  const reuse = review.getByRole('region', { name: 'Reuse Team edit' })
  await expect(reuse).toContainText('Used by list, create')
  await reuse.getByRole('button', { name: 'Review reuse' }).click()
  const grant = reuse.getByRole('button', { name: 'Grant access' })
  await reuse.getByRole('checkbox', { name: /^Team edit/ }).check()
  await reuse.getByRole('checkbox', { name: /^I trust this unsigned version/ }).check()
  await expect(grant).toBeDisabled()
  await reuse.getByRole('checkbox', { name: /Allow this additional HTTP access/ }).check()
  await page.screenshot({ path: test.info().outputPath('review-reuse.png') })
  await grant.click()
  await expect(review.getByText('2 of 2 selected nodes ready')).toBeVisible()
  await expect(reuse).toHaveCount(0)
  expect((await linked()).sort()).toEqual(['Team edit', 'Team read'])
  await review.getByRole('button', { name: 'Apply to draft' }).click()
  await expect(review).toBeHidden()

  const current = async () => {
    const { flow: saved } = await flows.getFlow({ id: flow.id }, caller)
    return saved?.nodes.slice(1).map(n => [n.type, JSON.parse(n.configJson) as unknown])
  }
  const saveDraft = page.getByRole('button', { name: /^Save/ }).first()
  await saveDraft.click()
  await expect.poll(current).toEqual(configs.map(config => [target.kind, config]))
  // One step returns both nodes to the old release. The grant does not change.
  await page.getByRole('button', { name: 'Undo', exact: true }).click()
  await saveDraft.click()
  await expect.poll(current).toEqual(configs.map(config => [source.kind, config]))
  expect(await linked()).toHaveLength(2)

  // Plan 514: the read-only account moves from the credentials page.
  await page.goto('/credentials?view=flat')
  const row = page.getByRole('row').filter({ hasText: 'Team read' })
  await expect(row).toContainText('google-calendar 0.2.0')
  await page.getByRole('button', { name: 'Actions for credential Team read' }).click()
  await page.getByRole('menuitem', { name: 'Move to google-calendar 0.3.0' }).click()
  await expect(page.getByText('Nodes on google-calendar 0.2.0 keep working')).toBeVisible()
  await page.screenshot({ path: test.info().outputPath('move.png') })
  await page.getByRole('button', { name: 'Move credential' }).click()
  await expect(row).toContainText('google-calendar 0.3.0')
  await page.screenshot({ path: test.info().outputPath('moved.png') })
  const { flow: after } = await flows.getFlow({ id: flow.id }, caller)
  expect(after?.publishedVersion).toBe(flow.publishedVersion)
})
