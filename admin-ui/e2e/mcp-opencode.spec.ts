import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'

// Optional real client probe. All client state lives under the disposable fixture.
test.use({ trace: 'off' })
test('OpenCode v2 discovers the server and signs in with PKCE', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_MCP_OAUTH !== '1', 'requires OpenCode v2 and the public UI origin')
  const runtime = process.env.E2E_RUNTIME
  if (!runtime) throw Error('Missing fixture')
  const cwd = mkdtempSync(join(runtime, 'opencode-'))
  const env = {
    PATH: process.env.PATH, HOME: cwd, XDG_CONFIG_HOME: join(cwd, 'config'),
    XDG_STATE_HOME: join(cwd, 'state'), XDG_CACHE_HOME: join(cwd, 'cache'), XDG_DATA_HOME: join(cwd, 'data'),
  }
  const oc = (...args: string[]) => execFileSync('opencode', args, { cwd, env, encoding: 'utf8', timeout: 12000 })
  const api = (...args: string[]): unknown => JSON.parse(oc('api', ...args))
  writeFileSync(join(cwd, 'opencode.json'), JSON.stringify({ mcp: { servers: { wormation: {
    type: 'remote', url: `${baseURL}/mcp`, oauth: { scope: 'flows:read flows:write' },
  } } } }))
  oc('service', 'set', 'port', '18974')
  try {
    const status = () => api('get', '/api/mcp')
    await expect.poll(status, { timeout: 12000 }).toMatchObject({ data: [{ name: 'wormation', status: { status: 'needs_auth' } }] })
    const result = status()
    if (!result || typeof result !== 'object' || !('data' in result) || !Array.isArray(result.data)) throw Error('Missing MCP status')
    const server: unknown = result.data[0]
    if (!server || typeof server !== 'object' || !('integrationID' in server) || typeof server.integrationID !== 'string') throw Error('Missing MCP integration')
    const path = `/api/integration/${encodeURIComponent(server.integrationID)}`
    const integration = api('get', path)
    if (!integration || typeof integration !== 'object' || !('data' in integration) || !integration.data || typeof integration.data !== 'object'
      || !('methods' in integration.data) || !Array.isArray(integration.data.methods)) throw Error('Missing methods')
    const method: unknown = integration.data.methods[0]
    if (!method || typeof method !== 'object' || !('id' in method)) throw Error('Missing method ID')
    const auth = api('post', `${path}/connect/oauth`, '--data', JSON.stringify({ methodID: method.id }))
    if (!auth || typeof auth !== 'object' || !('data' in auth) || !auth.data || typeof auth.data !== 'object'
      || !('url' in auth.data) || typeof auth.data.url !== 'string' || !auth.data.url.startsWith(`${baseURL}/oauth/authorize?`)) throw Error('Missing authorization URL')
    await page.goto(auth.data.url)
    await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
    await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.getByRole('button', { name: 'Edit drafts' }).click()
    await page.getByRole('button', { name: /^Authorize/ }).click()
    await expect.poll(status, { timeout: 12000 }).toMatchObject({ data: [{ name: 'wormation', status: { status: 'connected' } }] })
  } finally {
    oc('service', 'stop')
    rmSync(cwd, { recursive: true, force: true })
  }
})
