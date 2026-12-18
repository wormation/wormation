import { readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'

test('review and retain an embedded credential when retiring its disabled version', async ({ page, baseURL }) => {
  const bundles = process.env.E2E_PROVIDER_BUNDLES
  test.skip(!bundles, 'Set E2E_PROVIDER_BUNDLES to the shared Commerce fixture directory')
  if (!baseURL || !bundles) throw new Error('Missing fixture configuration')
  test.setTimeout(90000)
  const transport = createTestTransport(baseURL)
  const plugins = createClient(PluginService, transport)
  const credentials = createClient(CredentialService, transport)
  const login = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(login)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const data: unknown = JSON.parse(await readFile(join(bundles, 'adobe-commerce.wormation-plugin'), 'utf8'))
  if (!data || typeof data !== 'object' || !('manifest' in data) || !data.manifest || typeof data.manifest !== 'object'
    || !('component' in data) || typeof data.component !== 'string') throw new Error('Invalid Commerce fixture')
  const manifest = { ...data.manifest, requires_provider: undefined, id: 'removal-shop' }
  const component = Buffer.from(data.component, 'base64')
  async function upload(version: string) {
    const { plugin } = await plugins.uploadPlugin({ manifestJson: JSON.stringify({ ...manifest, version }), component }, caller)
    if (!plugin) throw new Error('Missing plugin')
    return plugin
  }
  const old = await upload('0.4.0')
  const identity = { package: old.package, version: old.version }
  const type = old.credentialRequests.find(r => r.fields.includes('token'))?.id ?? old.credentialRequests[0]?.id
  if (!type) throw new Error('No token recipe')
  await plugins.setPluginActivation({ ...identity, enabled: true, approvedTypes: [type], hosts: old.requestedHosts }, caller)
  const { credential } = await credentials.createCredential({
    name: 'Store staging', type, fields: { origin: 'https://shop.example.com', token: 'fixture-token' },
  }, caller)
  if (!credential) throw new Error('Missing saved credential')
  // Place the account past the first 50 alphabetically without adding plugin dependencies.
  const fillers = []
  for (let i = 0; i < 51; i++) {
    const { credential: filler } = await credentials.createCredential({
      name: `Directory fixture ${i}`, type: 'openAiApi', fields: { apiKey: 'fixture-only' },
    }, caller)
    if (filler) fillers.push(filler.id)
  }
  expect(fillers).toHaveLength(51)
  await plugins.setPluginActivation({ ...identity, enabled: false }, caller)
  await page.setViewportSize({ width: 390, height: 600 })
  await page.goto('/plugins')
  await page.getByLabel('Email', { exact: true }).fill(login.email)
  await page.getByLabel('Password', { exact: true }).fill(login.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const remove = page.getByRole('button', { name: 'Remove removal-shop 0.4.0' })
  await remove.click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText('Store staging')).toBeVisible()
  await expect(dialog.getByText(/Install a compatible release/)).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Check again' })).toBeInViewport()
  const review = page.waitForEvent('popup')
  await dialog.getByText('Review credential').click()
  const directory = await review
  await expect(directory.locator(`#credential-${credential.id}`)).toBeFocused()
  await directory.close()
  for (const id of fillers) await credentials.deleteCredential({ id }, caller)
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
  await upload('0.5.0')
  await page.reload()
  await remove.click()
  await dialog.getByText('Manage capabilities').click()
  await dialog.getByRole('checkbox', { name: /access token/i }).first().check()
  await dialog.getByRole('checkbox', { name: /Store staging/ }).check()
  await dialog.getByRole('checkbox', { name: /I trust this unsigned/ }).check()
  await dialog.getByRole('button', { name: 'Enable', exact: true }).click()
  await expect(dialog.getByText(/No current nodes/)).toBeVisible()
  const installed = async () => (await plugins.listPlugins({}, caller)).plugins
    .filter(p => p.package === old.package).map(p => p.version).sort()
  expect(await installed()).toEqual(['0.4.0', '0.5.0'])
  await dialog.getByRole('button', { name: 'Remove', exact: true }).click()
  await expect(dialog).toBeHidden()
  await expect(remove).toHaveCount(0)
  expect(await installed()).toEqual(['0.5.0'])
  expect((await credentials.listCredentials({}, caller)).credentials.find(c => c.id === credential.id)?.linkedPluginTypes).toHaveLength(1)
  const target = { package: old.package, version: '0.5.0' }
  await expect(plugins.deletePlugin(target, caller)).rejects.toThrow()
  await credentials.deleteCredential({ id: credential.id }, caller)
  await plugins.setPluginActivation({ ...target, enabled: false }, caller)
  await plugins.deletePlugin(target, caller)
})
