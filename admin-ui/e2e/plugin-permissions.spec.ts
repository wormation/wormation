import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { createTestTransport } from './transport'

// Use absolute paths to the two release bundles. The test stack is disposable.
test('review Forgejo 2.0.0 beside 1.0.0 and persist individual grants', async ({ page, baseURL }, testInfo) => {
  const previous = process.env.E2E_FORGEJO_V1
  const current = process.env.E2E_FORGEJO_V2
  test.skip(!previous || !current, 'Set E2E_FORGEJO_V1 and E2E_FORGEJO_V2 to local bundles')
  if (!baseURL || !previous || !current) throw new Error('Missing fixture configuration')
  test.setTimeout(120_000)
  const transport = createTestTransport(baseURL)
  const plugins = createClient(PluginService, transport)
  let lookupRequests = 0
  page.on('request', request => {
    if (request.url().endsWith('/LookupPluginChoices')) lookupRequests++
  })
  const login = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(login)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  async function installed(version: string) {
    const plugin = (await plugins.listPlugins({}, caller)).plugins.find(p => p.package === 'forgejo' && p.version === version)
    if (!plugin) throw new Error(`Missing Forgejo ${version}`)
    return plugin
  }
  await page.goto('/plugins')
  await page.getByLabel('Email', { exact: true }).fill(login.email)
  await page.getByLabel('Password', { exact: true }).fill(login.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const upload = page.locator('input[type=file]').first()
  const dialog = page.getByRole('dialog')
  const button = (name: string) => dialog.getByRole('button', { name, exact: true })
  await upload.setInputFiles(previous)
  await button('Enable').click()
  await expect(dialog).toBeHidden()
  const old = await installed('1.0.0')
  expect(old.enabled).toBe(true)
  await upload.setInputFiles(current)
  await expect(dialog).toHaveAccessibleName('Enable forgejo 2.0.0?')
  const target = await installed('2.0.0')
  expect(target.operations).toHaveLength(88)
  expect(target.operations.every(op => !op.approved)).toBe(true)
  const manage = page.getByRole('listitem').filter({ has: page.getByRole('button', { name: 'Remove forgejo 2.0.0' }) })
    .getByRole('button', { name: 'Manage capabilities' })
  const all = button('Accept all node permissions')
  await expect(dialog.getByRole('checkbox', { name: /^Look up / })).toHaveCount(8)
  await all.press('Enter')
  await expect(all).toBeDisabled()
  await expect(dialog.getByText('83 of 83 selected', { exact: true })).toBeVisible()
  await expect(dialog.getByRole('checkbox', { name: /Forgejo connection/ })).not.toBeChecked()
  await button('Not now').click()
  await expect(dialog).toBeHidden()
  expect((await installed('2.0.0')).enabled).toBe(false)
  await manage.click()
  await expect(dialog.getByText('0 of 83 selected', { exact: true })).toBeVisible()
  await dialog.screenshot({ path: testInfo.outputPath('desktop.png') })
  await page.setViewportSize({ width: 375, height: 720 })
  await button('Accept all lookups').click()
  const raw = dialog.getByRole('checkbox', { name: /^binary-upload-raw/ })
  await expect(raw).not.toBeChecked()
  await all.click()
  await expect(raw).toBeChecked()
  await button('Undo').click()
  await expect(raw).not.toBeChecked()
  const nodes = dialog.getByRole('button', { name: /Show nodes for .* \(owner\)/ })
  await nodes.press('Enter')
  await dialog.getByRole('checkbox', { name: /\(owner\) · forgejo\.uploads$/ }).press('Space')
  await expect(nodes).toHaveText('25 of 26 nodes')
  await nodes.click()
  await expect(dialog.getByRole('checkbox', { name: /\(owner\) 25 of 26/ })).toHaveJSProperty('indeterminate', true)
  expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  await expect(button('Enable')).toBeInViewport()
  await expect(dialog.getByRole('heading', { name: 'forgejo 2.0.0' })).toBeInViewport()
  await dialog.screenshot({ path: testInfo.outputPath('narrow.png') })
  await button('Enable').click()
  await expect(dialog).toBeHidden()
  const saved = await installed('2.0.0')
  expect(saved.operations.filter(op => op.approved)).toHaveLength(82)
  for (const op of saved.operations) {
    const excluded = op.operation === 'choices:owner' && op.kind.includes('.forgejo.uploads@')
    expect(op.approved).toBe(op.operation.startsWith('choices:') && !excluded)
  }
  await manage.click()
  await expect(nodes).toHaveText('25 of 26 nodes')
  await all.click()
  await button('Save capabilities').click()
  await expect(dialog).toBeHidden()
  expect((await installed('2.0.0')).operations.every(op => op.approved)).toBe(true)
  expect((await installed('1.0.0')).operations).toEqual(old.operations)
  expect(lookupRequests).toBe(0)
})
