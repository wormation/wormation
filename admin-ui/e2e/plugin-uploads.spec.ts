import { readFile } from 'node:fs/promises'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { createTestTransport } from './transport'

test('review and revoke upload formats independently for the installed kind', async ({ page, baseURL }) => {
  const path = process.env.E2E_UPLOAD_BUNDLE
  test.skip(!path, 'Set E2E_UPLOAD_BUNDLE to the packed scoped guest')
  if (!baseURL || !path) throw new Error('Missing fixture configuration')
  const transport = createTestTransport(baseURL)
  const plugins = createClient(PluginService, transport)
  const login = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(login)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const data: unknown = JSON.parse(await readFile(path, 'utf8'))
  if (!data || typeof data !== 'object' || !('manifest' in data)
    || !('component' in data) || typeof data.component !== 'string') throw new Error('Invalid scoped fixture')
  const { plugin } = await plugins.uploadPlugin({
    manifestJson: JSON.stringify(data.manifest), component: Buffer.from(data.component, 'base64'),
  }, caller)
  if (!plugin) throw new Error('Missing installation')
  const approved = async () => (await plugins.listPlugins({}, caller)).plugins
    .find(p => p.installation === plugin.installation)?.operations.filter(op => op.approved).map(op => op.operation).sort()
  await page.goto('/plugins')
  await page.getByLabel('Email', { exact: true }).fill(login.email)
  await page.getByLabel('Password', { exact: true }).fill(login.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const manage = page.getByRole('listitem').filter({ has: page.getByRole('button', { name: 'Remove scoped 1.0.0' }) })
    .getByRole('button', { name: 'Manage capabilities' })
  await manage.click()
  const dialog = page.getByRole('dialog')
  const formats = ['binary-upload', 'binary-upload-form-data', 'binary-upload-raw']
  const checkbox = (name: string) => dialog.getByRole('checkbox', { name: `${name} · test.upload`, exact: true })
  for (const name of formats) {
    await expect(checkbox(name)).not.toBeChecked()
    await checkbox(name).check()
  }
  await dialog.getByRole('button', { name: 'Enable', exact: true }).click()
  await expect.poll(approved).toEqual(formats)
  await manage.click()
  await checkbox('binary-upload-raw').uncheck()
  await dialog.getByRole('button', { name: 'Save capabilities' }).click()
  await expect.poll(approved).toEqual(formats.slice(0, 2))
})
