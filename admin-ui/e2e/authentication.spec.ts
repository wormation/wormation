import { createClient, Code } from '@connectrpc/connect'
import { createGrpcWebTransport } from '@connectrpc/connect-web'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { AuthenticationAction, TeamService } from '../src/gen/wormation/v1/team_pb'
import { releaseTestTenants } from './tenant-fixture'

releaseTestTenants('sso-secondary')

const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const issuer = 'http://127.0.0.1:18382/oidc'

test('test a signed identity without provisioning, activate and require fresh owner SSO', async ({
  page,
  browser,
  baseURL,
}) => {
  test.setTimeout(90000)
  if (!baseURL) throw new Error('Missing URL')
  const transport = createGrpcWebTransport({ baseUrl: baseURL })
  const auth = createClient(AuthService, transport)
  const team = createClient(TeamService, transport)
  const { token } = await auth.login(admin)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  expect((await team.listAuditEvents({ limit: 1 }, caller)).events[0]).toMatchObject({
    action: 'auth.password_login',
    accessChannel: 'api',
  })
  const initial = await team.getAuthentication({}, caller)
  await expect(auth.login({ ...admin, browserSession: true, password: 'wrong-password' }))
    .rejects.toMatchObject({ code: Code.Unauthenticated })
  const failure = (await team.listAuditEvents({ limit: 1 }, caller)).events[0]
  expect(failure).toMatchObject({
    action: 'auth.password_login_failed',
    actorId: '',
    accessChannel: 'admin_ui',
  })
  expect(JSON.parse(failure!.detailsJson)).toEqual({ reason: 'invalid_credentials' })
  await expect(team.setLocalLogin({ enabled: false }, caller)).rejects.toMatchObject({
    code: Code.PermissionDenied,
  })
  await page.goto('/admin/settings/authentication')
  await page.getByLabel('Email', { exact: true }).fill(admin.email)
  await page.getByLabel('Password', { exact: true }).fill(admin.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const deployed = !!process.env.E2E_OIDC_DEPLOYMENT
  expect(initial.source).toBe(deployed ? 'deployment' : 'disabled')
  await page.getByRole('button', { name: deployed ? 'Take over' : 'Set up single sign-on' }).click()
  if (deployed) await expect(page.getByLabel('Client secret')).toHaveValue('')
  await page.getByLabel('Issuer URL').fill(issuer)
  await page.getByLabel('Client ID').fill('confidential')
  await page.getByLabel('Confidential client').check()
  await page.getByLabel('Client secret').fill('test-secret')
  if (process.env.GUIDE_SCREENSHOTS)
    await page
      .locator('form')
      .filter({ hasText: 'Unpublished configuration' })
      .screenshot({ path: 'public/help-screenshots/authentication.png' })
  await page.getByRole('button', { name: 'Save draft' }).click()
  const testButton = page.getByRole('button', { name: 'Test sign-in' })
  await expect(testButton).toBeVisible()
  await expect(
    team.configureAuthentication({ action: AuthenticationAction.DISCARD, version: initial.version }, caller),
  ).rejects.toMatchObject({ code: Code.Aborted })
  const state = await team.getAuthentication({}, caller)
  expect(JSON.stringify(state)).not.toContain('test-secret')
  expect(state.active?.clientId).toBe(deployed ? 'deployed' : undefined)
  const popup = page.waitForEvent('popup')
  await testButton.click()
  const tab = await popup
  await expect(page.getByText('Verified sso@example.test · viewer')).toBeVisible({ timeout: 10000 })
  await tab.close()
  expect((await team.listMembers({}, caller)).members.some((m) => m.email === 'sso@example.test')).toBeFalsy()
  await expect(
    team.configureAuthentication({ version: state.version, action: AuthenticationAction.ACTIVATE }, caller),
  ).rejects.toMatchObject({ code: Code.FailedPrecondition })
  await page.getByRole('button', { name: 'Activate', exact: true }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Activate' }).click()
  await expect(page.getByText('Live sign-in · Admin settings')).toBeVisible()
  // Test another revision in the same interactive session. A failed preview
  // must neither provision the identity nor displace the working login.
  for (const [clientId, expected] of [
    ['conflict', 'Email already belongs'],
    ['unverified', 'Verification failed'],
    ['invalid', 'Verification failed'],
    ['unmatched', 'Verification failed'],
    ['cancel', 'Sign-in canceled'],
    ['groups', 'Verified sso@example.test · admin'],
  ] as const) {
    await page.getByRole('button', { name: 'Edit as draft' }).click()
    await page.getByLabel('Confidential client').uncheck()
    await page.getByLabel('Client ID').fill(clientId)
    if (clientId === 'unmatched') {
      await page.getByRole('button', { name: 'Add group' }).click()
      await page.getByLabel('Group', { exact: true }).fill('missing')
    }
    if (clientId === 'groups') {
      for (const [group, role] of [
        ['staff', 'editor'],
        ['admins', 'admin'],
      ] as const) {
        await page.getByRole('button', { name: 'Add group' }).click()
        await page.getByLabel('Group', { exact: true }).last().fill(group)
        await page.getByRole('combobox', { name: 'Role' }).last().click()
        await page.getByRole('option', { name: role, exact: true }).click()
      }
    }
    await page.getByRole('button', { name: 'Save draft' }).click()
    const opened = page.waitForEvent('popup')
    await testButton.click()
    const preview = await opened
    await expect(page.getByText(expected)).toBeVisible({ timeout: 10000 })
    await preview.close()
    await page.getByRole('button', { name: 'Discard draft' }).click()
    await expect(page.getByRole('button', { name: 'Edit as draft' })).toBeVisible()
  }
  await page.getByRole('button', { name: 'Edit as draft' }).click()
  await expect(page.getByLabel('Client secret')).toHaveValue('')
  await page.getByLabel('Issuer URL').fill(`${issuer}/missing`)
  await page.getByLabel('Client secret').fill('rotated-secret')
  await page.getByRole('button', { name: 'Save draft' }).click()
  await expect(page.getByText('Discovery failed', { exact: false })).toBeVisible()
  await page.getByLabel('Issuer URL').fill(issuer)
  await page.getByRole('button', { name: 'Save draft' }).click()
  const rotation = page.waitForEvent('popup')
  await testButton.click()
  const rotatedTab = await rotation
  await expect(page.getByText('Verified sso@example.test · viewer')).toBeVisible({ timeout: 10000 })
  await rotatedTab.close()
  await page.getByRole('button', { name: 'Activate', exact: true }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Activate' }).click()
  await expect(testButton).toHaveCount(0)
  const audit = await team.listAuditEvents({ limit: 50 }, caller)
  expect(audit.events.find(event => event.action === 'oidc.save')?.accessChannel).toBe('admin_ui')
  expect(JSON.stringify(audit)).not.toMatch(/rotated-secret|test-secret|deployment-only/)
  const context = await browser.newContext({ baseURL })
  // Only a live, browser-bound sign-in counts, not a draft test or a replay.
  const start = await context.request.get('/auth/oidc/start', { maxRedirects: 0 })
  const signInState = new URL(start.headers().location!).searchParams.get('state')
  if (!signInState) throw Error('Missing OIDC state')
  const callback = `/auth/oidc/callback?state=${encodeURIComponent(signInState)}&error=access_denied`
  for (let i = 0; i < 2; i++) {
    const canceled = await context.request.get(callback, { maxRedirects: 0 })
    expect(canceled.headers().location).toBe('/login?sso=failed')
  }
  const failures = (await team.listAuditEvents({ limit: 50 }, caller)).events
    .filter(event => event.action === 'auth.oidc_login_failed')
  expect(failures).toHaveLength(1)
  expect(failures[0]).toMatchObject({ accessChannel: 'admin_ui', actorId: '', targetId: '' })
  expect(JSON.parse(failures[0]!.detailsJson)).toEqual({ reason: 'canceled' })
  const user = await context.newPage()
  await user.goto('/login')
  await user.getByText('Sign in with Single sign-on').click()
  await expect
    .poll(
      async () =>
        (await team.listMembers({}, caller)).members.find((m) => m.email === 'sso@example.test')?.role,
    )
    .toBe('viewer')
  const member = (await team.listMembers({}, caller)).members.find((m) => m.email === 'sso@example.test')
  if (!member) throw new Error('Missing SSO user')
  await team.setMember({ userId: member.id, role: 'owner' }, caller)
  await user.goto('/admin/settings/team')
  await expect(user.getByRole('button', { name: 'Require SSO' })).toBeDisabled()
  await user.getByText('Verify with SSO').click()
  await user.goto('/admin/settings/team')
  await user.getByRole('button', { name: 'Require SSO' }).click()
  await user.getByRole('alertdialog').getByRole('button', { name: 'Require SSO' }).click()
  const restore = user.getByRole('button', { name: 'Allow password sign-in' })
  await expect(restore).toBeVisible()
  await expect(auth.login(admin)).rejects.toMatchObject({ code: Code.PermissionDenied })
  await expect(team.listMembers({}, caller)).rejects.toMatchObject({ code: Code.Unauthenticated })
  await page.goto('/login')
  await expect(page.getByText('SSO required', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Sign out' }).click()
  await expect(page.getByText('Sign in with Single sign-on')).toBeVisible()
  await expect(page.getByLabel('Password', { exact: true })).toHaveCount(0)
  await restore.click()
  await user.getByRole('alertdialog').getByRole('button', { name: 'Allow passwords' }).click()
  await expect(user.getByRole('button', { name: 'Require SSO' })).toBeVisible()
  const second = { headers: { Authorization: `Bearer ${(await auth.login(admin)).token}` } }
  const { tenantId } = await team.createTenant({ name: 'SSO secondary', slug: 'sso-secondary' }, second)
  await team.switchTenant({ tenantId }, second)
  const invite = await team.invite({ email: member.email, role: 'viewer' }, second)
  const cookies = await context.cookies()
  await team.acceptInvitation({ token: invite.token }, { headers: {
    cookie: cookies.map(c => `${c.name}=${c.value}`).join('; '),
    'x-csrf-token': cookies.find(c => c.name.endsWith('-csrf'))?.value ?? '',
  } })
  await user.goto('/auth/oidc/start?next=%2Fadmin%2Fsettings%2Fteam')
  // The smoke stack serves the callback and the UI on different ports.
  await expect(user).toHaveURL(/\/admin\/settings\/team$/)
  await user.goto('/admin/settings/team')
  await expect(user.getByRole('button', { name: 'Require SSO' })).toBeEnabled()
  await user.goto('/profile')
  const profile = user.getByRole('main')
  await expect(profile).toContainText(member.email)
  await expect(profile.getByText('owner', { exact: true })).toBeVisible()
  const endpoint = user.getByRole('textbox', { name: 'MCP server URL' })
  await expect(endpoint).toHaveValue(/\/mcp$/)
  const publicUrl = await endpoint.inputValue()
  const switcher = await context.newPage()
  await switcher.goto('/select-tenant')
  await switcher.getByRole('main').getByRole('button', { name: /SSO secondary/ }).click()
  // With no unsaved edits, the stale tab reloads the shell at /flows.
  await expect(user).toHaveURL(/\/flows$/)
  await switcher.close()
  await user.goto('/profile')
  await expect(profile).toContainText('SSO secondary')
  await expect(profile.getByText('viewer', { exact: true })).toBeVisible()
  await expect(endpoint).toHaveValue(publicUrl)
  await context.clearCookies()
  await user.goto('/login')
  await user.getByText('Sign in with Single sign-on').click()
  await expect(user).toHaveURL(/\/select-tenant/)
  await user.goto('/profile')
  await expect(user).toHaveURL(/\/select-tenant\?redirect=/)
  await expect(endpoint).toHaveCount(0)
  await user.getByRole('button', { name: /SSO secondary/ }).click()
  await expect(user).toHaveURL(/\/profile$/)
  await expect(profile).toContainText('SSO secondary')
  await context.close()
  const active = await team.getAuthentication({}, caller)
  await team.configureAuthentication({ action: AuthenticationAction.DISABLE, version: active.version }, caller)
  expect((await team.getAuthentication({}, caller)).source).toBe('disabled')
})
