import { Code, createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { PluginQuality, PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { createTestTransport } from './transport'

test('browse curated plugins, their quality and screenshots', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Run with just test-e2e')
  const transport = createTestTransport(baseURL)
  const plugins = createClient(PluginService, transport)
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const list = await plugins.listCuratedPlugins({}, caller)
  expect(list.plugins.find(plugin => plugin.package === 'orders')?.quality).toBe(PluginQuality.SILVER)
  await expect(plugins.listCuratedPlugins({})).rejects.toMatchObject({ code: Code.Unauthenticated })
  await expect(plugins.getCuratedImage({ package: 'orders', sha256: 'e'.repeat(64) }, caller)).rejects.toMatchObject({ code: Code.NotFound })

  const requests = new Set<string>()
  let images = 0
  page.on('request', request => {
    if (request.url().startsWith('http')) requests.add(new URL(request.url()).host)
    if (request.url().endsWith('/GetCuratedImage')) images++
  })
  await page.goto('/admin/settings/plugins')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'Plugin catalog', exact: true }).click()
  const cards = page.getByRole('list', { name: 'Tested plugins' }).getByRole('listitem')
  await expect(cards).toHaveCount(2)
  await expect(cards.filter({ hasText: 'Orders' })).toContainText('Quality: Silver')
  await expect(cards.filter({ hasText: 'Orders' }).locator('img')).toBeVisible()
  expect(images).toBe(1)

  await page.getByRole('button', { name: 'Commerce', exact: true }).click()
  await expect(cards).toHaveCount(1)
  await page.getByRole('button', { name: 'Orders', exact: true }).focus()
  await page.keyboard.press('Enter')
  const details = page.getByRole('dialog').filter({ hasText: 'Quality checks' })
  await expect(details).toContainText('Enter the ID by hand')
  const enlarge = details.getByRole('button', { name: /^Enlarge screenshot 1/ })
  await enlarge.focus()
  await page.keyboard.press('Enter')
  const viewer = page.getByRole('dialog', { name: 'Orders screenshot 1 of 3' })
  await expect(viewer.getByRole('img', { name: 'Orders node 1' })).toBeVisible()
  await page.keyboard.press('ArrowRight')
  await expect(page.getByRole('dialog', { name: 'Orders screenshot 2 of 3' }).getByRole('img', { name: 'Orders node 2' })).toBeVisible()
  await page.keyboard.press('ArrowRight')
  await expect(page.getByRole('dialog', { name: 'Orders screenshot 3 of 3' })).toContainText('Screenshot unavailable')
  await page.keyboard.press('Escape')
  await expect(details).toBeVisible()
  await expect(details.getByRole('button', { name: /^Enlarge screenshot 3/ })).toBeFocused()
  await expect(details.getByRole('button', { name: 'Install v1.2.0' })).toBeEnabled()
  await page.keyboard.press('Escape')
  await expect(details).toBeHidden()

  await page.setViewportSize({ width: 390, height: 844 })
  expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0)
  expect([...requests]).toEqual([new URL(baseURL).host])
})
