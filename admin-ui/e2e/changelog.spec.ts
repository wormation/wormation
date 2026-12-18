import { readFileSync } from 'node:fs'

import { expect, test } from '@playwright/test'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'

const version = readFileSync('../Cargo.toml', 'utf8').match(/^version = "([^"]+)"/m)?.[1]
for (const width of [1440, 390]) {
  test(`installation release history at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    await page.goto('/admin/settings/system')
    await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
    await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.getByRole('button', { name: 'Check now' }).click()
    await expect(page.getByRole('link', { name: /Security update.*1 release behind/ })).toBeVisible()
    if (width < 768) await page.getByRole('button', { name: 'Open admin settings navigation' }).click()
    await page.getByRole('link', { name: /Changelog\s*1/ }).click()
    await expect(page.getByText('CVE-2026-12345', { exact: true })).toBeVisible()
    await expect(page.getByText('Security section', { exact: true })).toBeVisible()
    const current = page.getByRole('article').filter({ hasText: 'Installed' }).first()
    await expect(current).toContainText(`v${version}`)
    await expect(current).toContainText('Installed')
    await page.getByRole('searchbox').fill(`v${version}`)
    await expect(page.getByRole('article')).toHaveCount(2)
    await page.getByRole('link', { name: 'Help' }).click()
    await expect(page.getByRole('dialog')).toContainText('Check the installed release')
  })

  test(`tenant editor has no update indicator at ${width}px`, async ({ page, baseURL }) => {
    if (!baseURL) throw Error('Missing baseURL')
    const transport = createTestTransport(baseURL)
    const auth = createClient(AuthService, transport)
    const team = createClient(TeamService, transport)
    const { token } = await auth.login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
    const email = `editor-${width}@example.test`
    const invitation = await team.invite({ email, role: 'editor' }, { headers: { authorization: `Bearer ${token}` } })
    await team.redeemInvitation({ token: invitation.token, displayName: 'Editor', password: 'editor-pass-12345' })
    await page.setViewportSize({ width, height: 900 })
    await page.goto('/flows')
    await page.getByLabel('Email', { exact: true }).fill(email)
    await page.getByLabel('Password', { exact: true }).fill('editor-pass-12345')
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await expect(page.locator('#account-menu-button')).toBeVisible()
    await expect(page.locator('a[href="/admin/settings/changelog"]')).toHaveCount(0)
  })
}
