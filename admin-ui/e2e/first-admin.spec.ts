import { Code, createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { createTestTransport } from './transport'

test('create the first administrator once, then sign in normally', async ({ page, context, baseURL }) => {
  test.skip(!process.env.E2E_FIRST_ADMIN, 'Requires an empty installation')
  if (!baseURL) throw new Error('Missing URL')
  const api = createClient(AuthService, createTestTransport(baseURL))
  const local = { headers: { origin: baseURL } }
  const account = { email: 'first@example.test', password: 'browser-smoke-password' }
  await expect(api.createFirstAdmin(account, { headers: { origin: 'https://other.example' } }))
    .rejects.toMatchObject({ code: Code.PermissionDenied })
  await expect(api.createFirstAdmin({ ...account, password: 'short' }, local))
    .rejects.toMatchObject({ code: Code.InvalidArgument })
  await expect(api.createFirstAdmin({ ...account, email: 'invalid' }, local))
    .rejects.toMatchObject({ code: Code.InvalidArgument })
  const other = await context.newPage()
  await other.goto('/login')
  await expect(other.getByRole('heading', { name: 'Create your administrator account' })).toBeVisible()
  await expect(other.getByRole('button', { name: 'Sign in with a passkey' })).toHaveCount(0)
  await page.goto('/login')
  await page.getByLabel('Email', { exact: true }).fill('first@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByLabel('Confirm password').fill('mismatch')
  await expect(page.getByText('Passwords do not match.')).toBeVisible()
  await page.getByLabel('Confirm password').fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Create administrator' }).click()
  await expect(page.getByText('Administrator created. Sign in to continue.')).toBeVisible()
  await expect(page.getByLabel('Email')).toHaveValue('first@example.test')
  await expect(page.getByLabel('Password')).toHaveValue('')
  expect((await api.getSetupStatus({}, local)).available).toBe(false)
  await expect(api.createFirstAdmin({ ...account, email: 'other@example.test' }, local))
    .rejects.toMatchObject({ code: Code.FailedPrecondition })
  await other.reload()
  await expect(other.getByRole('heading', { name: 'Sign in' })).toBeVisible()
  await page.getByLabel('Password').fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page).not.toHaveURL(/\/login/)
})
