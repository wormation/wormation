import { execFileSync } from 'node:child_process'
import { Code, createClient } from '@connectrpc/connect'
import { createGrpcWebTransport } from '@connectrpc/connect-web'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'

test('gRPC-Web carries the server retry delay without a GitHub request', async ({ page, baseURL }) => {
  const container = process.env.E2E_POSTGRES
  if (!container || !baseURL) throw new Error('Run with just test-e2e')
  const transport = createGrpcWebTransport({ baseUrl: baseURL })
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}`, 'x-wormation-node-versions': '1' } }
  const plugins = createClient(PluginService, transport)
  const sql = (statement: string) => execFileSync('docker', [
    'exec', container, 'psql', '-v', 'ON_ERROR_STOP=1', '-U', 'wormation', '-c', statement,
  ])
  await page.goto('/admin/settings/plugins')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByText('Marketplace', { exact: true }).click()
  const button = page.getByRole('button', { name: 'Search GitHub' })
  await expect(button).toBeEnabled()
  sql(`UPDATE github_anonymous_budget SET state=jsonb_build_object('until',
    floor(extract(epoch FROM clock_timestamp())*1000)::bigint+90000)`)
  try {
    await page.getByRole('button', { name: 'Configure GitHub search' }).click()
    await page.getByRole('button', { name: 'Create credential' }).click()
    const dialog = page.getByRole('dialog')
    await dialog.getByLabel('Name', { exact: true }).fill('Public search fixture')
    await dialog.locator('#credential-token').fill('mock-search-token')
    await dialog.getByRole('button', { name: 'Save credential' }).click()
    await expect(dialog).toBeHidden()
    sql(`INSERT INTO github_search_budgets(tenant_id,credential_id,state)
      SELECT tenant_id,id,jsonb_build_object('until',floor(extract(epoch FROM clock_timestamp())*1000)::bigint+180000)
      FROM credentials WHERE name='Public search fixture'`)
    await page.getByRole('button', { name: 'Save search credential' }).click()
    await expect(page.getByText(/Authenticated · public only/)).toBeVisible()
    const binding = await plugins.listPluginSources({}, caller)
    expect(binding.githubCredentialId).toBeTruthy()
    await expect(plugins.searchPlugins({}, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
    await expect(plugins.setGithubSearch({ expectedRevision: binding.githubRevision - 1n }, caller))
      .rejects.toMatchObject({ code: Code.FailedPrecondition })
    const target = { case: 'publicGithub', value: { expectedRevision: binding.githubRevision } } as const
    const job = await plugins.fetchPlugin({ target }, caller)
    const instance = { name: 'Search fixture', provider: 'github', credentialId: binding.githubCredentialId, enabled: true }
    const connection = await plugins.fetchPlugin({ target: { case: 'testInstance', value: instance } }, caller)
    const { id: instanceId } = await plugins.saveMarketplaceInstance({ instance }, caller)
    const named = await plugins.fetchPlugin({ target: { case: 'marketplace', value: {
      instanceId, revision: 1n, operation: { case: 'search', value: 'public' },
    } } }, caller)
    await page.reload()
    await page.getByText('Marketplace', { exact: true }).click()
    await expect(page.getByText(/Authenticated · public only/)).toBeVisible()
    await button.click()
    await expect(page.getByText(/Retry the limited search in 1[5-8]\ds/)).toBeVisible({ timeout: 15000 })
    for (const { id } of [job, connection, named]) {
      const prior = await plugins.getPluginFetch({ id }, caller)
      expect(prior.retrySeconds).toBeGreaterThan(150)
    }
    await plugins.removeMarketplaceInstance({ id: instanceId, revision: 1n }, caller)
    await page.getByRole('button', { name: 'Configure GitHub search' }).click()
    await page.locator('#github-search').click()
    await page.getByRole('option', { name: 'Anonymous' }).click()
    await page.getByRole('button', { name: 'Restore anonymous search' }).click()
    await expect(page.getByText(/Anonymous \(up to/)).toBeVisible()
    await expect(plugins.getPluginFetch({ id: job.id }, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
    await expect(plugins.fetchPlugin({ target }, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
    await button.click()
    await expect(page.getByText(/Retry the limited search in \d+s/)).toBeVisible()
    await expect(button).toBeDisabled()
  } finally {
    sql("UPDATE github_anonymous_budget SET state='{}'")
  }
})
