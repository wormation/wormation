import { readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { Code, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowPurgeOutcome, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { PluginService, type PluginVersion } from '../src/gen/wormation/v1/plugin_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { releaseTestTenants } from './tenant-fixture'

// Built by plugin-adobe-commerce/fixtures/build-shared.sh. No shop or real keys needed.
const bundles = process.env.E2E_PROVIDER_BUNDLES
if (bundles) releaseTestTenants('provider-isolation')
test('Commerce and order sync require independent credential grants', async ({ page, baseURL }) => {
  test.skip(!bundles, 'Set E2E_PROVIDER_BUNDLES to the shared Commerce fixture directory')
  if (!baseURL || !bundles) throw new Error('Missing fixture configuration')
  test.setTimeout(90000)
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const plugins = createClient(PluginService, transport)
  const credentials = createClient(CredentialService, transport)
  const team = createClient(TeamService, transport)
  const { token } = await auth.login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  async function upload(name: string, user = caller) {
    const standalone = name === 'adobe-commerce-credentials' && process.env.E2E_STANDALONE_PROVIDER
    const data: unknown = JSON.parse(await readFile(standalone || join(bundles ?? '', `${name}.wormation-plugin`), 'utf8'))
    if (!data || typeof data !== 'object' || !('manifest' in data) || !('component' in data)
      || typeof data.component !== 'string') throw new Error(`Invalid bundle: ${name}`)
    const { plugin } = await plugins.uploadPlugin({
      manifestJson: JSON.stringify(data.manifest), component: Buffer.from(data.component, 'base64'),
    }, user)
    if (!plugin) throw new Error('Missing installed version')
    return plugin
  }
  function identity(p: PluginVersion) { return { package: p.package, version: p.version } }
  function activate(p: PluginVersion) {
    return {
      ...identity(p), enabled: true, hosts: p.requestedHosts,
      approvedTypes: p.credentialRequests.map(r => r.id),
    }
  }
  const missing = { code: Code.FailedPrecondition }
  await expect(upload('order-sync')).rejects.toMatchObject(missing)
  const provider = await upload('adobe-commerce-credentials')
  expect(provider.credentialProvider).toBe(true)
  expect(provider.kinds).toHaveLength(0)
  await expect(plugins.setPluginActivation(activate(provider), caller)).rejects.toThrow()
  const approvals = { ...activate(provider), enabled: false }
  const suspend = { ...approvals, approvedTypes: [], hosts: [] }
  await expect(plugins.setPluginActivation({ ...approvals, hosts: [] }, caller)).rejects.toThrow()
  await plugins.setPluginActivation(approvals, caller)
  const descriptors = (await credentials.listCredentialTypes({}, caller)).types
    .filter(t => t.credentialProvider && t.pluginPackage === provider.package)
  expect(descriptors).toHaveLength(2)
  const accounts = []
  for (const type of descriptors) {
    expect(type.unavailable).toBe(false)
    const fields: Record<string, string> = type.fields.some(f => f.name === 'client_id')
      ? { origin: 'https://example.com/instance', client_id: 'fixture', client_secret: 'fixture-secret' }
      : { origin: 'https://shop.example.com', token: 'fixture-token' }
    const { credential } = await credentials.createCredential({ name: type.displayName, type: type.type, fields }, caller)
    if (!credential) throw new Error('Missing provider credential')
    expect(credential.linkedPluginTypes).toEqual([])
    accounts.push(credential.id)
  }
  await expect(plugins.deletePlugin(identity(provider), caller)).rejects.toThrow()
  const commerce = await upload('adobe-commerce')
  const sync = await upload('order-sync')
  for (const consumer of [commerce, sync]) {
    expect(consumer.providerPin).toBe(provider.providerPin)
    expect(consumer.credentialRequests).toHaveLength(2)
    await plugins.setPluginActivation(activate(consumer), caller)
  }
  const inspect = () => plugins.inspectPluginRemoval({ ...identity(provider), digest: provider.digest }, caller)
  const summary = await inspect()
  expect(summary.dependentPackages).toBe(2n)
  const details = await plugins.listPluginRemovalCredentials({
    ...identity(provider), digest: provider.digest, installation: summary.installation,
  }, caller)
  expect(details.credentials.map(c => c.id).sort()).toEqual([...accounts].sort())
  expect(details.credentials.every(c => !c.targets.length)).toBe(true)
  await expect(plugins.deletePlugin(identity(provider), caller)).rejects.toThrow()
  async function links(id: string) {
    return (await credentials.listCredentials({}, caller)).credentials.find(c => c.id === id)?.linkedPluginTypes
  }
  async function link(p: PluginVersion, id: string, grant: boolean) {
    const { installation, candidates } = await plugins.listPluginCredentials(identity(p), caller)
    const c = candidates.find(row => row.id === id)
    if (!c) throw new Error('Missing standalone account')
    expect(c.sourcePackage).toBe(provider.package)
    await plugins.setPluginActivation({
      ...activate(p), installation, acknowledgeUnsigned: true,
      changes: [{ id, targetType: c.targetType, revision: c.revision, grant }],
    }, caller)
  }
  for (const id of accounts) {
    expect(await links(id)).toEqual([])
    await link(commerce, id, true)
    await link(sync, id, true)
    expect(await links(id)).toHaveLength(2)
    const saved = (await credentials.listCredentials({}, caller)).credentials.find(c => c.id === id)
    if (saved?.publicMeta.service_path === '/instance') {
      const current = { id, expectedUpdatedAt: saved.updatedAt }
      const origin = 'https://example.com'
      await expect(credentials.updateCredential({ ...current, fields: { origin } }, caller)).rejects.toMatchObject({ code: Code.InvalidArgument })
      const { credential: moved } = await credentials.updateCredential({
        ...current, fields: { origin, client_secret: 'replacement-fixture' },
      }, caller)
      expect(moved?.publicMeta.service_path).toBe('')
      expect(moved?.linkedPluginTypes).toHaveLength(2)
      await credentials.updateCredential({
        id, expectedUpdatedAt: moved?.updatedAt, fields: { origin: `${origin}/instance`, client_secret: 'fixture-secret' },
      }, caller)
    }
    await plugins.setPluginActivation(suspend, caller)
    expect(await links(id)).toEqual([])
    await expect(credentials.updateCredential({ id, name: 'Blocked' }, caller)).rejects.toThrow()
    await link(sync, id, false)
    await expect(link(sync, id, true)).rejects.toThrow()
    await plugins.setPluginActivation(approvals, caller)
    expect(await links(id)).toHaveLength(1)
  }
  const flows = createClient(FlowService, transport)
  const config = { operation: 'product.list', credential: accounts[0], returnAll: false, $expressions: { limit: '{{ 100 }}' } }
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Provider form', nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'shop', type: commerce.kinds[0], x: 300, configJson: JSON.stringify(config) },
    ], edges: [{ from: 'start', to: 'shop' }],
  } }, caller)
  if (!flow) throw new Error('Missing provider flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).press('Enter')
  const node = page.locator('.rm-node').filter({ hasText: 'Adobe Commerce' }).locator('.node-tile')
  await node.dblclick()
  const picker = page.locator('#shop-credential')
  await expect(picker).toContainText(descriptors[0].displayName)
  await picker.press('Enter')
  for (const type of descriptors) await expect(page.getByRole('option', { name: type.displayName })).toBeVisible()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Edit credential' }).press('Enter')
  const editor = page.getByRole('dialog', { name: 'Edit credential' })
  await expect(editor).toContainText('Provider-owned account')
  await expect(editor).toContainText('Edits affect all linked plugins')
  await expect(editor.locator('#credential-origin')).toHaveValue(descriptors[0].fields.some(f => f.name === 'client_id')
    ? 'https://example.com/instance' : 'https://shop.example.com')
  await expect(editor.getByRole('button', { name: 'Test connection' })).toHaveCount(descriptors[0].testable ? 1 : 0)
  await page.keyboard.press('Escape')
  await expect(picker).toBeFocused()
  await expect(page.locator('#shop-limit')).toHaveCount(0)
  await page.locator('#shop-returnAll').press('Space')
  await expect(page.locator('#shop-limit')).toHaveText('{{ 100 }}')
  await page.locator('#shop-returnAll').press('Space')
  await expect(page.locator('#shop-limit')).toHaveCount(0)
  await page.getByText('Edit as JSON').press('Enter')
  const raw = await page.getByLabel('Node configuration JSON', { exact: true }).inputValue()
  expect(JSON.parse(raw)).toEqual(config)
  await link(commerce, accounts[0], false)
  await page.reload()
  await node.dblclick()
  await expect(picker).toHaveAttribute('aria-invalid', 'true')
  await expect(picker).toContainText('Unavailable credential')
  await expect(page.getByText('The selected credential is no longer available.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  // Archived flows still pin the consumer. Purge only this test's flow.
  await flows.archiveFlow({ id: flow.id }, caller)
  const archived = (await flows.previewFlowPurge({}, caller)).flows.find(row => row.id === flow.id)
  if (!archived) throw new Error('Missing archived provider flow')
  const { results } = await flows.purgeArchivedFlows({ selections: [{ id: flow.id, archiveId: archived.archiveId }] }, caller)
  expect(results[0]?.outcome).toBe(FlowPurgeOutcome.PURGED)
  await link(commerce, accounts[0], true)
  async function remove(consumer: PluginVersion) {
    const { installation } = await plugins.listPluginCredentials(identity(consumer), caller)
    await plugins.deletePlugin({ ...identity(consumer), installation }, caller)
  }
  for (const [index, request] of commerce.credentialRequests.entries()) {
    const oauth = request.strategy.startsWith('OAuth')
    const fields: Record<string, string> = oauth
      ? { origin: 'https://example.com/instance', client_id: 'fixture', client_secret: 'fixture-secret' }
      : { origin: 'https://shop.example.com', token: 'fixture-token', store_code: 'de' }
    const { credential } = await credentials.createCredential({ name: request.label, type: request.id, fields }, caller)
    if (!credential) throw new Error('Missing credential')
    const access = async () => (await credentials.listCredentials({}, caller)).credentials
      .find(c => c.id === credential.id)?.linkedPluginTypes
    async function change(grant: boolean, acknowledgeUnsigned = true) {
      const { installation, candidates } = await plugins.listPluginCredentials(identity(sync), caller)
      const candidate = candidates.find(c => c.id === credential?.id)
      if (!candidate) throw new Error('Missing shared provider candidate')
      expect(candidate.sourcePackage).toBe(commerce.package)
      expect(candidate.reason).toBe('')
      await plugins.setPluginActivation({
        ...activate(sync), installation, acknowledgeUnsigned,
        changes: [{ id: candidate.id, revision: candidate.revision, targetType: candidate.targetType, grant }],
      }, caller)
    }
    expect(await access()).toEqual([request.id])
    await expect(change(true, false)).rejects.toThrow()
    await change(true)
    expect(await access()).toHaveLength(2)
    expect((await inspect()).dependentCredentials).toBe(3n)
    await change(false)
    expect(await access()).toEqual([request.id])
    if (index === commerce.credentialRequests.length - 1) {
      await change(true)
      await remove(commerce)
      expect(await access()).toHaveLength(1)
      expect(await access()).not.toContain(request.id)
      expect((await inspect()).dependentCredentials).toBe(3n)
      await expect(remove(sync)).rejects.toThrow()
    }
    await credentials.deleteCredential({ id: credential.id }, caller)
  }
  await remove(sync)
  expect((await inspect()).dependentPackages).toBe(0n)
  expect((await inspect()).dependentCredentials).toBe(2n)
  await expect(plugins.deletePlugin(identity(provider), caller)).rejects.toThrow()
  for (const id of accounts) {
    expect(await links(id)).toEqual([])
    const { credential } = await credentials.updateCredential({ id, name: `Retained ${id}` }, caller)
    expect(credential?.name).toBe(`Retained ${id}`)
    await credentials.deleteCredential({ id }, caller)
  }
  const { tenantId } = await team.createTenant({ slug: 'provider-isolation', name: 'Provider isolation' }, caller)
  const other = await auth.login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const second = { headers: { Authorization: `Bearer ${other.token}` } }
  await team.switchTenant({ tenantId }, second)
  await expect(upload('order-sync', second)).rejects.toMatchObject(missing)
  await plugins.deletePlugin(identity(provider), caller)
})
