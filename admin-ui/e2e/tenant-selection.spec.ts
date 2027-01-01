import { create, toBinary } from '@bufbuild/protobuf'
import { Code, ConnectError, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test, type Page } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { ListTenantsResponseSchema, TeamService } from '../src/gen/wormation/v1/team_pb'
import { grpcSuccess } from './grpc'
import { releaseTestTenants } from './tenant-fixture'

const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }
async function login(page: Page, account = admin) {
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
}

releaseTestTenants('london-branch')

test('select a workspace, edit its branding and enforce selection on every login', async ({ page, baseURL }) => {
  if (!baseURL) throw Error('Missing test URL')
  const transport = createTestTransport(baseURL)
  const team = createClient(TeamService, transport)
  const auth = createClient(AuthService, transport)
  await page.goto('/admin/settings/tenants')
  await login(page)
  await page.getByLabel('Name', { exact: true }).fill('London office')
  await page.getByLabel('Slug', { exact: true }).fill('london-branch')
  await page.getByLabel('Description (').fill('European operations')
  await page.getByLabel('Tags (').fill('UK, Uk, Support')
  await page.getByText('Choose tenant icon').click()
  await page.getByLabel('Search tenant icons').fill('rocket')
  await page.locator('input[value="rocket"]').check()
  await page.getByRole('button', { name: 'Create tenant' }).click()
  const row = page.getByRole('row').filter({ hasText: 'London office' })
  await expect(row).toContainText('Active')
  await expect(row).toContainText('European operations')
  await expect(row.locator('[data-resource-icon=rocket]')).toBeVisible()
  await page.goto('/select-tenant')
  await expect(page.getByRole('main').getByRole('button', { name: /London office/ })).toBeDisabled()
  await page.getByRole('main').getByRole('button', { name: 'Sign out' }).click()
  await expect(page).toHaveURL(/\/login/)
  await page.goto('/admin/settings/tenant-profile')
  await login(page)
  await expect(page).toHaveURL(/\/select-tenant\?redirect=/)
  await expect(page.locator('header')).toHaveCount(0)
  const cookies = await page.context().cookies()
  const caller = { headers: {
    cookie: cookies.map(c => `${c.name}=${c.value}`).join('; '),
    'x-csrf-token': cookies.find(c => c.name.endsWith('-csrf'))?.value ?? '',
  } }
  expect((await auth.getCurrentUser({}, caller)).user).toMatchObject({ tenantId: '', role: '', tenantSelectionRequired: true })
  for (const call of [() => team.listInstallationTenants({}, caller), () => team.listMembers({}, caller)]) {
    const failure = await call().catch(e => ConnectError.from(e))
    if (!(failure instanceof ConnectError)) throw Error('Unselected session accessed workspace data')
    expect(failure.code).toBe(Code.FailedPrecondition)
    expect(failure.metadata.get('x-wormation-tenant-selection-required')).toBe('1')
  }
  await expect(team.switchTenant({ tenantId: crypto.randomUUID() }, caller)).rejects.toMatchObject({ code: Code.PermissionDenied })
  await page.setViewportSize({ width: 360, height: 760 })
  await page.emulateMedia({ colorScheme: 'dark' })
  const card = page.getByRole('button', { name: /London office/ })
  await expect(card).toContainText('support')
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(360)
  await card.focus()
  await card.press('Enter')
  await expect(page).toHaveURL(/\/admin\/settings\/tenant-profile$/)
  await page.setViewportSize({ width: 1600, height: 1000 })
  await page.getByLabel('Name', { exact: true }).fill('London HQ')
  await page.getByRole('button', { name: 'Save details' }).click()
  const header = page.getByRole('button', { name: 'Active tenant: London HQ' })
  await expect(header).toBeVisible()
  const png = await page.evaluate(() => document.createElement('canvas').toDataURL().split(',')[1] ?? '')
  await page.locator('input[type=file]').setInputFiles({ name: 'branch.png', mimeType: 'image/png', buffer: Buffer.from(png, 'base64') })
  await page.getByRole('button', { name: 'Use this size' }).click()
  await page.getByRole('button', { name: 'Save logo' }).click()
  await expect(header.locator('img')).toBeVisible()
  await page.reload()
  await expect(header.locator('img')).toBeVisible()
  await page.getByRole('button', { name: 'Reset to icon fallback' }).click()
  await expect(header.locator('[data-resource-icon=rocket]')).toBeVisible()
  await page.goto('/select-tenant')
  await page.getByRole('main').getByRole('button', { name: 'Sign out' }).click()
  await login(page)
  await expect(page).toHaveURL(/\/select-tenant/)
  await page.goto('/flows')
  await expect(page).toHaveURL(/\/select-tenant\?redirect=/)
  await page.route('**/wormation.v1.TeamService/ListTenants', route => grpcSuccess(route, toBinary(
    ListTenantsResponseSchema, create(ListTenantsResponseSchema, {
      tenants: Array.from({ length: 6 }, (_, index) => ({
        id: String(index), name: `Office ${index}`, canSwitch: index !== 3, tags: index === 3 ? ['finance'] : [],
      })),
    }),
  )))
  await page.reload()
  await page.getByLabel('Filter tenants').fill('finan')
  await expect(page.getByRole('button', { name: /Office/ })).toHaveCount(1)
  await expect(page.getByRole('button', { name: /Office 3.*SSO required/ })).toBeDisabled()
})

test('a removed member retains a session but cannot enter a workspace', async ({ page, baseURL }) => {
  if (!baseURL) throw Error('Missing test URL')
  const transport = createTestTransport(baseURL)
  const team = createClient(TeamService, transport)
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login(admin)
  const caller = { headers: { authorization: `Bearer ${token}` } }
  const member = { email: 'removed@example.test', password: 'removed-test-password' }
  const invite = await team.invite({ email: member.email, role: 'viewer' }, caller)
  const { user } = await team.redeemInvitation({ token: invite.token, displayName: 'Removed', password: member.password })
  if (!user) throw Error('Missing member')
  await page.goto('/flows')
  await login(page, member)
  await expect(page).toHaveURL(/\/flows$/)
  await expect(page.getByRole('link', { name: 'Tables', exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: 'KV', exact: true })).toBeVisible()
  await team.setMember({ userId: user.id }, caller)
  // A background request may already have redirected the member and removed the link.
  await page.goto('/tables')
  await expect(page.getByText(/No tenant assigned/)).toBeVisible()
  await page.getByRole('button', { name: 'Sign out' }).click()
  await login(page, member)
  await expect(page.getByText(/No tenant assigned/)).toBeVisible()
  await page.getByRole('button', { name: 'Refresh tenants' }).click()
  await expect(page.getByText(/No tenant assigned/)).toBeVisible()
})
