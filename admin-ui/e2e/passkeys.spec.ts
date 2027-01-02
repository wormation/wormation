import { randomBytes } from 'node:crypto'
import { expect, test } from '@playwright/test'
import { Code, createClient } from '@connectrpc/connect'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { releaseTestTenants } from './tenant-fixture'
import { createTestTransport } from './transport'

const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const enabled = process.env.E2E_PASSKEYS === '1'

// Never persist passwords, assertion bodies or cookies in CI diagnostics.
test.use({ trace: 'off', screenshot: 'off' })
if (enabled && !process.env.E2E_FIRST_ADMIN) releaseTestTenants('passkey-secondary')

test('passkeys are hidden by default', async ({ page }) => {
  test.skip(enabled || !!process.env.E2E_FIRST_ADMIN)
  await page.goto('/login')
  await expect(page.getByLabel('Password', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Sign in with a passkey' })).toHaveCount(0)
})

test('password sign-in remains available without discovery or browser support', async ({ page }) => {
  test.skip(!enabled)
  const password = page.getByLabel('Password', { exact: true })
  const signIn = page.getByRole('button', { name: 'Sign in with a passkey' })
  await page.route('**/auth/oidc', route => route.abort(), { times: 1 })
  await page.goto('/login')
  await expect(password).toBeVisible()
  await expect(signIn).toHaveCount(0)
  await page.addInitScript(() => { Reflect.deleteProperty(window, 'PublicKeyCredential') })
  await page.reload()
  await expect(password).toBeVisible()
  await expect(signIn).toHaveCount(0)
})

test('discoverable passkeys across replicas, revocation and password fallback', async ({ page, context, baseURL, request }) => {
  test.skip(!enabled)
  test.setTimeout(90000)
  if (!baseURL) throw new Error('Missing URL')
  const cdp = await context.newCDPSession(page)
  await cdp.send('WebAuthn.enable')
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const password = page.getByLabel('Current password')
  const secondary = page.getByRole('button', { name: /Passkey workspace/ })
  async function localLogin(selectTenant = false) {
    await page.goto('/profile')
    await page.getByLabel('Email', { exact: true }).fill(admin.email)
    await page.getByLabel('Password', { exact: true }).fill(admin.password)
    await button('Sign in').click()
    if (selectTenant) await secondary.click()
    await expect(button('Add passkey')).toBeVisible()
  }
  async function register(name: string, synced: boolean) {
    const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', {
      options: { protocol: 'ctap2', transport: 'usb', hasResidentKey: true, hasUserVerification: true,
        defaultBackupEligibility: synced, defaultBackupState: synced,
        isUserVerified: true, automaticPresenceSimulation: true },
    })
    await button('Add passkey').click()
    await page.getByLabel('Passkey name').fill(name)
    await password.fill(admin.password)
    await button('Create passkey').click()
    await expect(button(`Rename ${name}`)).toBeVisible()
    const { credentials } = await cdp.send('WebAuthn.getCredentials', { authenticatorId })
    expect(credentials.map(c => c.isResidentCredential)).toEqual([true])
    return authenticatorId
  }

  // The proxy sends every finish to a second server with the same public origin.
  await page.route('**/wormation.v1.AuthService/FinishPasskey*', async route => {
    const url = new URL(route.request().url())
    url.port = '18383'
    const response = await route.fetch({ url: url.href })
    await route.fulfill({ response })
  })
  await localLogin()
  const rpc = createClient(AuthService, createTestTransport(baseURL))
  const { token } = await rpc.login(admin)
  const headers = { origin: baseURL, 'sec-fetch-site': 'same-origin' }
  await expect(rpc.listPasskeys({}, { headers: { ...headers, authorization: `Bearer ${token}` } }))
    .rejects.toMatchObject({ code: Code.PermissionDenied })
  await expect(rpc.listPasskeys({}, { headers: { ...headers, cookie: (await context.cookies()).map(c => `${c.name}=${c.value}`).join('; ') } }))
    .rejects.toMatchObject({ code: Code.PermissionDenied })
  await expect(rpc.beginPasskeyLogin({}, { headers: { origin: 'https://other.example.test' } }))
    .rejects.toMatchObject({ code: Code.PermissionDenied })

  await button('Add passkey').click()
  await page.getByLabel('Passkey name').fill('Test')
  await password.fill('wrong')
  await button('Create passkey').click()
  await expect(page.getByText('Check your current password.')).toBeVisible()
  await expect(password).toHaveValue('')
  await button('Cancel').click()
  const first = await register('Backup', false)
  await cdp.send('WebAuthn.removeVirtualAuthenticator', { authenticatorId: first })
  const primary = await register('Primary', true)
  await page.goto('/select-tenant')
  await page.getByRole('main').getByRole('button', { name: 'Sign out' }).click()
  await expect(page).toHaveURL(/\/login/)
  await page.goto('/profile')
  const signIn = button('Sign in with a passkey')
  await page.evaluate(() => {
    Object.defineProperty(navigator.credentials, 'get', {
      configurable: true, value: () => Promise.reject(new DOMException('Cancelled', 'NotAllowedError')),
    })
  })
  await signIn.click()
  await expect(page.getByRole('alert')).toContainText('did not finish')
  await expect(signIn).toBeFocused()
  await page.evaluate(() => { Reflect.deleteProperty(navigator.credentials, 'get') })
  for (const flags of [{ isBogusSignature: true }, { isBadUV: true }, { isBadUP: true }]) {
    await cdp.send('WebAuthn.setResponseOverrideBits', { authenticatorId: primary, ...flags })
    await signIn.click()
    await expect(page.getByRole('alert')).toContainText('verification failed')
    await expect(signIn).toBeFocused()
  }
  await cdp.send('WebAuthn.setResponseOverrideBits', {
    authenticatorId: primary, isBogusSignature: false, isBadUV: false, isBadUP: false,
  })
  await button('Sign in with a passkey').click()
  await expect(page.getByText(/This session/)).toBeVisible()
  await page.reload()
  await button('Rename Primary').click()
  await page.getByLabel('Passkey name').fill('Office')
  await password.fill(admin.password)
  await button('Save name').click()
  await expect(button('Remove Office')).toBeVisible()

  // The key belongs to the account, even in a tenant added after enrollment.
  const team = createClient(TeamService, createTestTransport(baseURL))
  await team.createTenant({ name: 'Passkey workspace', slug: 'passkey-secondary' },
    { headers: { authorization: `Bearer ${token}` } })
  // Signing in on the way to OAuth must still present both choice screens.
  const redirect = 'http://127.0.0.1:18381/test-agent/callback'
  const client: unknown = await (await request.post('/oauth/register', {
    data: { client_name: 'Passkey test', redirect_uris: [redirect], token_endpoint_auth_method: 'none' },
  })).json()
  if (!client || typeof client !== 'object' || !('client_id' in client)
    || typeof client.client_id !== 'string') throw new Error('Client registration failed')
  const params = new URLSearchParams({
    client_id: client.client_id, resource: `${baseURL}/mcp`, redirect_uri: redirect,
    response_type: 'code', state: 'test-state', code_challenge_method: 'S256',
    code_challenge: randomBytes(32).toString('base64url'), scope: 'flows:read',
  })
  await context.clearCookies()
  await page.goto(`/oauth/authorize?${params}`)
  await signIn.click()
  await expect(page).toHaveURL(/\/select-tenant\?redirect=/)
  await secondary.click()
  await expect(page.getByRole('button', { name: /^Authorize/ })).toBeVisible()
  await expect(button('Admin')).toBeDisabled()
  await page.goto('/profile')
  const before = await context.cookies()
  await button('Remove Office').click()
  await expect(page.getByText(/including this one/)).toBeVisible()
  await password.fill(admin.password)
  await button('Remove passkey').click()
  await expect(button('Sign in')).toBeVisible()
  await context.addCookies(before)
  await localLogin(true)
  await page.addInitScript(() => { Reflect.deleteProperty(window, 'PublicKeyCredential') })
  await page.reload()
  await button('Remove Backup').click()
  await password.fill(admin.password)
  await button('Remove passkey').click()
  await expect(page.getByText('Passkey removed.')).toBeVisible()
  await expect(button('Remove Backup')).toHaveCount(0)
  await context.clearCookies()
  await page.goto('/profile')
  await page.getByLabel('Email', { exact: true }).fill(admin.email)
  await page.getByLabel('Password', { exact: true }).fill(admin.password)
  await button('Sign in').click()
  await secondary.click()
  await expect(page.getByRole('heading', { name: 'My profile' })).toBeVisible()
})
