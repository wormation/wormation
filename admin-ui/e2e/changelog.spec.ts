import { readFileSync } from 'node:fs'
import { execFileSync } from 'node:child_process'

import { expect, test } from '@playwright/test'
import { create, toBinary } from '@bufbuild/protobuf'
import { grpcSuccess } from './grpc'
import { GetUpdateStatusResponseSchema, SystemService, UpdateCheckState as State } from '../src/gen/wormation/v1/system_pb'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'

const version = readFileSync('../Cargo.toml', 'utf8').match(/^version = "([^"]+)"/m)?.[1]
test('Flows tracks published updates from cached reads without a manual check', async ({ page }) => {
  await page.clock.install()
  let manual = 0
  let reads = 0
  page.on('request', request => {
    if (request.url().endsWith('/CheckForUpdates')) manual++
  })
  await page.route('**/GetUpdateStatus', route => {
    reads++
    const available = reads === 2 || reads === 4
    const status = create(GetUpdateStatusResponseSchema, {
      state: reads === 1 ? State.PENDING : available ? State.UPDATE_AVAILABLE : State.UP_TO_DATE,
      releasesBehind: available ? 1 : 0,
    })
    return grpcSuccess(route, toBinary(GetUpdateStatusResponseSchema, status))
  })
  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.locator('#account-menu-button')).toBeVisible()
  await expect.poll(() => reads).toBe(1)
  const badge = page.getByRole('link', { name: /1 release behind/ })
  await expect(badge).toHaveCount(0)
  await page.clock.fastForward(11000)
  await expect(badge).toBeVisible()
  await page.clock.fastForward(300000)
  await expect(badge).toHaveCount(0)
  await page.clock.fastForward(300000)
  await expect(badge).toBeVisible()
  expect(manual).toBe(0)
})

test('published totals and security matches stay independent of outdated plugins', async ({ request, baseURL }) => {
  const container = process.env.E2E_POSTGRES
  if (!container || !baseURL) throw Error('Run with just test-e2e')
  const sql = (statement: string) => execFileSync('docker', [
    'exec', container, 'psql', '-At', '-v', 'ON_ERROR_STOP=1', '-U', 'wormation', '-c', statement,
  ], { encoding: 'utf8' }).trim()
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const system = createClient(SystemService, transport)
  const fixture = 'http://127.0.0.1:18382/release-backfill'
  const pluginFetches = () => sql('SELECT count(*) FROM plugin_fetches')
  const before = pluginFetches()
  const refresh = async () => {
    sql("UPDATE installation_verified_updates SET checked_at=now()-interval '1 hour'")
    await system.checkForUpdates({}, caller)
    return system.getUpdateStatus({}, caller)
  }
  try {
    sql(`INSERT INTO plugin_versions(tenant_id,package,version,digest,kinds,requested_hosts,component,provenance)
      SELECT id,'outdated-fixture',v,decode(repeat('00',32),'hex'),'{demo.test}','{}','fixture',
        '{"transport":"github","release":{"repository":"org/example","repository_id":31}}'
      FROM tenants CROSS JOIN unnest(ARRAY['1.0.0','2.0.0']) AS v WHERE slug='default'`)
    await request.post(fixture, { headers: { 'x-backfill': 'yes' } })
    const status = await refresh()
    expect(status).toMatchObject({
      latestVersion: '99.0.59', latestReleaseDate: '2026-01-02', releasesBehind: 60,
      securityReleasesBehind: 1, newerReleasesTruncated: true,
    })
    expect(status.newerReleases).toHaveLength(50)
    expect(status.newerReleases[0]?.summary).toContain('notes unavailable')
    expect(status.newerReleases[49]?.securityMatches[0]?.itemText).toBe('Important fix')
    expect(pluginFetches()).toBe(before)
  } finally {
    await request.post(fixture)
    sql("DELETE FROM plugin_versions WHERE package='outdated-fixture'")
    await refresh()
  }
})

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
    await page.getByRole('button', { name: 'Check now' }).click()
    const update = page.getByRole('article').filter({ hasText: 'v99.0.0' })
    await expect(update.getByRole('link', { name: 'Compare' })).toHaveAttribute('href', 'https://github.com/wormation/wormation/compare/v0.1.0...v99.0.0')
    await expect(page.getByText('Unpublished fix')).toHaveCount(0)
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
