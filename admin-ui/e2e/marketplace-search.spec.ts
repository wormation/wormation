import { execFileSync } from 'node:child_process'
import { Code, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { GithubLimitReason, PluginService } from '../src/gen/wormation/v1/plugin_pb'

test('gRPC-Web carries the server retry delay without a GitHub request', async ({ page, baseURL }) => {
  const container = process.env.E2E_POSTGRES
  if (!container || !baseURL) throw new Error('Run with just test-e2e')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const plugins = createClient(PluginService, transport)
  const sql = (statement: string) => execFileSync('docker', [
    'exec', container, 'psql', '-v', 'ON_ERROR_STOP=1', '-U', 'wormation', '-c', statement,
  ])
  await page.goto('/admin/settings/plugins')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  sql(`UPDATE github_topic_cache SET pages=jsonb_build_array(jsonb_build_object(
    'repos','[[31,"org/example","fixture plugin"]]'::jsonb,'validated',floor(extract(epoch FROM now()))::bigint,
    'more',false,'partial',false))`)
  const openMarketplace = async () => {
    await page.getByRole('button', { name: /^More plugin sections/ }).click()
    await page.getByRole('menuitemradio', { name: 'Community marketplace' }).click()
  }
  await openMarketplace()
  const button = page.getByRole('button', { name: 'Search GitHub' })
  await expect(page.getByText('org/example', { exact: true })).toBeVisible()
  expect((await plugins.browseGithub({}, caller)).results?.repositories[0]?.installed).toBe(false)
  sql(`INSERT INTO plugin_versions(tenant_id,package,version,digest,kinds,requested_hosts,component,provenance)
    SELECT id,'browse-fixture','1.0.0',decode(repeat('00',32),'hex'),'{demo.test}','{}','fixture',
      '{"transport":"github","release":{"repository":"org/example","repository_id":31}}'
    FROM tenants WHERE slug='default'`)
  try {
    expect((await plugins.browseGithub({}, caller)).results?.repositories[0]?.installed).toBe(true)
  } finally {
    sql("DELETE FROM plugin_versions WHERE package='browse-fixture'")
  }
  if (process.env.E2E_MARKETPLACE_REPLICA) {
    const replica = createClient(PluginService, createTestTransport('http://127.0.0.1:18383'))
    expect((await replica.browseGithub({ query: 'demo' }, caller)).loaded).toBe(1)
  }
  await page.getByPlaceholder('Filter loaded plugins').fill('other')
  await expect(page.getByText(/No matches in loaded plugins/)).toBeVisible()
  await page.getByPlaceholder('Filter loaded plugins').clear()
  await expect(page.getByText('org/example', { exact: true })).toBeVisible()
  sql(`UPDATE github_anonymous_budget SET state=jsonb_build_object('until',
    floor(extract(epoch FROM clock_timestamp())*1000)::bigint+90000)`)
  try {
    await page.getByRole('button', { name: 'Instances', exact: true }).click()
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
    expect(binding.githubReleaseCredentialId).toBe('')
    await expect(plugins.browseGithub({}, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
    await page.getByRole('button', { name: 'Configure GitHub releases' }).click()
    await page.locator('#github-releases').click()
    await page.getByRole('option', { name: /Public search fixture/ }).click()
    await page.getByRole('button', { name: 'Save release credential' }).click()
    await expect(page.getByText(/Releases: Authenticated/)).toBeVisible()
    const both = await plugins.listPluginSources({}, caller)
    expect(both.githubReleaseCredentialId).toBe(binding.githubCredentialId)
    expect(both.githubRevision).toBe(binding.githubRevision)
    sql(`UPDATE github_search_budgets SET core=jsonb_build_object('remaining',8,
      'reset',floor(extract(epoch FROM clock_timestamp())*1000)::bigint+180000)`)
    await page.getByRole('button', { name: 'Browse', exact: true }).click()
    await page.getByLabel('GitHub repository', { exact: true }).fill('org/example')
    await page.getByRole('button', { name: 'Open repository' }).click()
    await expect(page.getByText(/^Remaining requests reserved for Preview/)).toBeVisible({ timeout: 15000 })
    await page.getByRole('button', { name: 'Instances', exact: true }).click()
    await page.getByRole('button', { name: 'Configure GitHub releases' }).click()
    await page.locator('#github-releases').click()
    await page.getByRole('option', { name: 'Anonymous' }).click()
    await page.getByRole('button', { name: 'Restore anonymous releases' }).click()
    await expect(page.getByText(/Releases: Anonymous/)).toBeVisible()
    await expect(plugins.fetchPlugin({ target: { case: 'openGithubRepository', value: 'org/example' },
      expectedReleaseRevision: both.githubReleaseRevision }, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
    await expect(plugins.searchPlugins({}, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
    await expect(plugins.setGithubSearch({ expectedRevision: binding.githubRevision - 1n }, caller))
      .rejects.toMatchObject({ code: Code.FailedPrecondition })
    const target = { case: 'publicGithub', value: { expectedRevision: binding.githubRevision } } as const
    const job = await plugins.fetchPlugin({ target }, caller)
    const instance = { name: 'Search fixture', provider: 'github', credentialId: binding.githubCredentialId, enabled: true }
    const connection = await plugins.fetchPlugin({ target: { case: 'testInstance', value: instance } }, caller)
    const { id: instanceId } = await plugins.saveMarketplaceInstance({ instance }, caller)
    const shared = await plugins.fetchPlugin({ target: { case: 'marketplace', value: {
      instanceId, revision: 1n, operation: { case: 'repository', value: { name: 'org/example', id: 31n } },
    } } }, caller)
    await expect.poll(async () => (await plugins.getPluginFetch({ id: shared.id }, caller)).limitReason, { timeout: 15000 })
      .toBe(GithubLimitReason.PREVIEW_RESERVE)
    const named = await plugins.fetchPlugin({ target: { case: 'marketplace', value: {
      instanceId, revision: 1n, operation: { case: 'search', value: 'public' },
    } } }, caller)
    await page.reload()
    await openMarketplace()
    await page.getByRole('button', { name: 'Instances', exact: true }).click()
    await expect(page.getByText(/Authenticated · public only/)).toBeVisible()
    await page.getByRole('button', { name: 'Browse', exact: true }).click()
    await page.getByPlaceholder('Search plugins').fill('public')
    await button.click()
    await expect(page.getByText(/Retry the limited search in 1[5-8]\ds/)).toBeVisible({ timeout: 15000 })
    for (const { id } of [job, connection, named]) {
      const prior = await plugins.getPluginFetch({ id }, caller)
      expect(prior.retrySeconds).toBeGreaterThan(150)
    }
    await plugins.removeMarketplaceInstance({ id: instanceId, revision: 1n }, caller)
    await page.getByRole('button', { name: 'Instances', exact: true }).click()
    await page.getByRole('button', { name: 'Configure GitHub search' }).click()
    await page.locator('#github-search').click()
    await page.getByRole('option', { name: 'Anonymous' }).click()
    await page.getByRole('button', { name: 'Restore anonymous search' }).click()
    await expect(page.getByText(/Anonymous \(up to/)).toBeVisible()
    await expect(plugins.getPluginFetch({ id: job.id }, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
    await expect(plugins.fetchPlugin({ target }, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
    await page.getByRole('button', { name: 'Browse', exact: true }).click()
    await page.getByPlaceholder('Search plugins').fill('public')
    await button.click()
    await expect(page.getByText(/Retry the limited search in \d+s/)).toBeVisible()
    await expect(button).toBeDisabled()
  } finally {
    sql("UPDATE github_anonymous_budget SET state='{}'")
    sql("UPDATE github_topic_cache SET pages='[]'")
  }
})
