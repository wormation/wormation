import { readFile } from 'node:fs/promises'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

test('WordPress draft import, operation defaults, visibility and reopen', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  await createClient(CredentialService, transport).createCredential({
    name: 'Node Smoke Tests · WordPress application password', type: 'httpBasic',
    fields: { origin: 'https://blog.example.test', username: 'test', password: 'fixture-only' },
  }, caller)
  const bundleJson = await readFile('../examples/node-smoke-tests/55-wordpress-draft.json', 'utf8')
  const { flowIds: [id] } = await createClient(VersionService, transport).importBundle({ bundleJson }, caller)
  await page.goto(`/flows/${id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const tile = page.locator('.rm-node').filter({ hasText: 'WordPress' }).locator('.node-tile')
  await tile.dblclick()
  const choose = async (label: string) => {
    await page.locator('#draft-operation').click()
    await page.getByRole('option', { name: label, exact: true }).click()
  }
  await expect(page.locator('#draft-status')).toContainText('Draft')
  await expect(page.getByText('Category IDs (JSON array)', { exact: true })).toBeVisible()
  await choose('Pages · Update page')
  await expect(page.locator('#draft-status')).toContainText('Keep current status')
  await expect(page.getByText('Category IDs (JSON array)', { exact: true })).toHaveCount(0)
  await choose('Users · Create user')
  await expect(page.locator('#draft-role')).toContainText('Subscriber')
  await choose('Users · Update user')
  await expect(page.locator('#draft-role')).toContainText('Keep current roles')
  await expect(page.locator('#draft-username')).toHaveCount(0)
  await choose('Users · Get all users')
  await expect(page.locator('#draft-page')).toBeVisible()
  await page.locator('#draft-pagination').click()
  await page.getByRole('option', { name: 'All pages' }).click()
  await expect(page.locator('#draft-page')).toHaveCount(0)
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await tile.dblclick()
  await expect(page.locator('#draft-pagination')).toContainText('All pages')
})
