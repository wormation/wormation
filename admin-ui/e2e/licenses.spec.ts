import { expect, test } from '@playwright/test'
import { readFileSync } from 'node:fs'

test('public notices include both icon licenses and contextual help', async ({ page }) => {
  await page.goto('/login')
  await page.getByRole('link', { name: 'Open-source licenses' }).click()
  await page.getByLabel('Component scope').selectOption('asset')
  await page.getByLabel('License SPDX').selectOption('ISC AND MIT')
  await page.getByRole('searchbox').fill('Cole Bemis')
  await page.locator('summary').filter({ hasText: 'Feather Icons' }).click()
  const lucide = readFileSync('node_modules/@lucide/vue/LICENSE', 'utf8')
  expect(await page.locator('details[open] pre').first().textContent()).toContain(lucide)
  const version: unknown = JSON.parse(readFileSync('node_modules/@lucide/vue/package.json', 'utf8')).version
  await expect(page.locator('details[open] summary')).toContainText(String(version))
  const download = page.waitForEvent('download')
  await page.getByText('Download full text').click()
  expect(readFileSync(await (await download).path())).toEqual(readFileSync('public/licenses/THIRD_PARTY_LICENSES.txt'))
  await page.getByRole('link', { name: 'Help' }).click()
  await expect(page.getByRole('dialog')).toContainText('Find a notice')
})

test('signed-in account menu opens notices', async ({ page }) => {
  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'Account menu' }).click()
  await page.getByRole('menuitem', { name: 'Open-source licenses', exact: true }).click()
  await expect(page.getByRole('searchbox')).toBeVisible()
})
