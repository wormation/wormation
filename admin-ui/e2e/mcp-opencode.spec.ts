import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'

// Optional real client probe. All client state lives under the disposable fixture.
test.use({ trace: 'off' })
test('OpenCode v2 signs in with PKCE and renews access on reconnect', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_MCP_OAUTH !== '1', 'requires OpenCode v2 and the public UI origin')
  const runtime = process.env.E2E_RUNTIME
  const container = process.env.E2E_POSTGRES
  if (!runtime || !container) throw Error('Missing fixture')
  const sql = (statement: string) => execFileSync('docker', [
    'exec', container, 'psql', '-XAtq', '-v', 'ON_ERROR_STOP=1', '-U', 'wormation', '-c', statement,
  ], { encoding: 'utf8' }).trim()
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
    const clientId = new URL(auth.data.url).searchParams.get('client_id')
    if (!clientId || !/^[0-9a-f-]{36}$/.test(clientId)) throw Error('Missing registered client')
    await page.goto(auth.data.url)
    await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
    await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.getByRole('button', { name: 'Edit drafts' }).click()
    await page.getByRole('button', { name: /^Authorize/ }).click()
    await expect.poll(status, { timeout: 12000 }).toMatchObject({ data: [{ name: 'wormation', status: { status: 'connected' } }] })
    // Replace the disposable client process so it must reconnect using stored credentials.
    oc('service', 'stop')
    expect(sql(`UPDATE api_tokens SET expires_at=now() WHERE mcp_client_id='${clientId}' RETURNING 1`)).toBe('1')
    await expect.poll(status, { timeout: 12000 }).toMatchObject({ data: [{ name: 'wormation', status: { status: 'connected' } }] })
    expect(sql(`SELECT count(*) FROM mcp_consumed_refresh_tokens r JOIN api_tokens t
      ON t.id=r.connection_id AND t.tenant_id=r.tenant_id WHERE t.mcp_client_id='${clientId}'`)).toBe('1')
  } finally {
    oc('service', 'stop')
    rmSync(cwd, { recursive: true, force: true })
  }
})
