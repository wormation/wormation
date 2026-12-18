import { execFileSync, spawn } from 'node:child_process'
import { lookup } from 'node:dns/promises'
import { once } from 'node:events'
import { readFileSync } from 'node:fs'
import { hostname, networkInterfaces } from 'node:os'
import { dirname, join } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { SystemService } from '../src/gen/wormation/v1/system_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'

// E2E_PLUGIN_NETWORK=1 just test-e2e plugin-network.spec.ts
// Requires a trusted mkcert CA and a local RFC 1918 hostname.
// Set E2E_PLUGIN_NETWORK_PORT to a free high port if another service owns 443.
test('private credential tests and installed WASM calls follow the current rule', async ({ baseURL, page }) => {
  test.skip(process.env.E2E_PLUGIN_NETWORK !== '1', 'Opt-in local HTTPS fixture')
  test.setTimeout(180000)
  const { E2E_RUNTIME: cwd, E2E_SERVER, E2E_DATABASE_URL, E2E_DRILL_KEY } = process.env
  if (!cwd || !E2E_SERVER || !baseURL || !E2E_DRILL_KEY) throw new Error('Missing isolated test environment')
  const host = hostname().toLowerCase()
  const { address } = await lookup(host, { family: 4 })
  expect(address).toMatch(/^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/)
  expect(Object.values(networkInterfaces()).flat().some(i => i?.address === address)).toBe(true)
  const port = Number(process.env.E2E_PLUGIN_NETWORK_PORT ?? 443)
  if (!Number.isInteger(port) || (port !== 443 && (port < 1024 || port > 65535))) throw new Error('Invalid fixture HTTPS port')
  const { origin } = new URL(`https://${host}:${port}`)
  const { origin: ipOrigin } = new URL(`https://${address}:${port}`)
  // Credential-derived hosts cover standard HTTPS only. Explicitly approve both
  // fixture authorities on other ports so the IP test still reaches TLS validation.
  const hosts = port === 443 ? [] : [`${host}:${port}`, `${address}:${port}`]
  execFileSync('mkcert', ['-cert-file', 'fixture.crt', '-key-file', 'fixture.key', host], { cwd })
  const transport = createTestTransport(baseURL)
  const login = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(login)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const plugins = createClient(PluginService, transport)
  const credentials = createClient(CredentialService, transport)
  const runs = createClient(RunService, transport)
  const system = createClient(SystemService, transport)
  const tenantId = (await createClient(TeamService, transport).listInstallationTenants({}, caller)).tenants[0]?.id
  if (!tenantId) throw new Error('Missing tenant')
  const worker = (id: string) => spawn(join(dirname(E2E_SERVER), 'wormation-worker'), [], {
    cwd, stdio: 'inherit', env: { DATABASE_URL: E2E_DATABASE_URL, WORMATION_CREDENTIALS_PRIVATE_KEY: E2E_DRILL_KEY,
      WORMATION_WORKER_ID: id, WORMATION_WORKER_POLL_SECS: '1' },
  })
  // Publish only the fixture interface. Docker owns the published port;
  // the test runner and both workers run as the normal development user.
  const endpoint = execFileSync('docker', ['run', '--detach', '--rm', '--publish', `${address}:${port}:8443`,
    '-v', `${cwd}/fixture.crt:/fixture.crt:ro`, '-v', `${cwd}/fixture.key:/fixture.key:ro`,
    'node:24-bookworm', 'node', '-e', `
      const read = require('node:fs').readFileSync
      require('node:https').createServer({ cert: read('/fixture.crt'), key: read('/fixture.key') }, (req, res) => {
        console.log(req.url)
        if (req.headers.authorization !== 'Bearer network-fixture') return res.writeHead(403).end()
        if (req.url === '/redirect') return res.writeHead(302, { location: '/unexpected' }).end()
        res.end('{}')
      }).listen(8443, () => console.log('ready'))
    `], { encoding: 'utf8' }).trim()
  const hits = () => execFileSync('docker', ['logs', endpoint], { encoding: 'utf8' }).trim().split('\n')
  let active = worker('plugin-a')
  try {
    await expect.poll(hits).toEqual(['ready'])
    await expect.poll(async () => (await system.listWorkers({}, caller)).workers.map(w => w.workerId), { timeout: 20000 }).toContain('plugin-a')
    const manifest = {
      id: 'netcheck', version: '1.0.0', kinds: ['example.hello'], hosts_from_credentials: true, hosts,
      credential_types: [{ id: 'token', label: 'Fixture token', fields: [{ name: 'token', label: 'Token', secret: true }],
        auth: { kind: 'bearer', token: 'token' }, test_path: '/test' }],
      credential_bindings: [{ type: 'token', kinds: ['example.hello'] }],
    }
    const { plugin } = await plugins.uploadPlugin({ manifestJson: JSON.stringify(manifest), component: readFileSync(join(cwd, 'network.wasm')) }, caller)
    const type = plugin?.credentialRequests[0]?.id
    const kind = plugin?.kinds[0]
    if (!plugin || !type || !kind) throw new Error('Missing pinned plugin')
    await plugins.setPluginActivation({ package: plugin.package, version: plugin.version, enabled: true, hosts, approvedTypes: [type] }, caller)
    const { credential } = await credentials.createCredential({ name: 'Fixture', type, fields: { origin, token: 'network-fixture' } }, caller)
    if (!credential) throw new Error('Missing credential')
    const { flow } = await createClient(FlowService, transport).saveFlow({ flow: { name: 'Network', nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'call', type: kind, configJson: JSON.stringify({ exercise: 'http', url: `${origin}/run`, credential: credential.id }) },
    ], edges: [{ from: 'start', to: 'call' }] } }, caller)
    if (!flow) throw new Error('Missing flow')
    const verify = async (allowed: boolean, resume?: () => Promise<void>) => {
      const before = hits().length
      const { jobId } = await credentials.testDraftCredential({ credentialId: credential.id, type, fields: { origin } }, caller)
      const { runId } = await runs.startRun({ flowId: flow.id, draft: flow }, caller)
      await resume?.()
      const expected = allowed ? 'succeeded' : 'failed'
      let status
      for await (const { job } of credentials.watchCredentialJob({ jobId }, caller)) {
        if (job?.status === 'failed' || job?.status === 'succeeded') {
          status = job
          break
        }
      }
      expect(status?.status, status?.error).toBe(expected)
      await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 20000 }).toBe(expected)
      if (!allowed) {
        expect(status?.error).toContain('Admin settings → Network access')
        expect((await runs.getRun({ runId }, caller)).state?.run?.error).toContain('restricted IP range')
      }
      expect(hits().slice(before).sort()).toEqual(allowed ? ['/run', '/test'] : [])
    }
    await verify(false)
    await page.goto('/admin/settings/network-access')
    await page.getByLabel('Email', { exact: true }).fill(login.email)
    await page.getByLabel('Password', { exact: true }).fill(login.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.locator('#network-tenant').click()
    await page.getByRole('option').first().click()
    await page.getByRole('button', { name: 'Add range' }).click()
    await expect(page.locator('#network-plugin, #network-origin')).toHaveCount(0)
    await page.locator('#network-cidr').fill('0.0.0.0/0')
    await page.getByRole('button', { name: 'Save range' }).click()
    await expect(page.getByText(/Only private IPv4/)).toBeVisible()
    await page.locator('#network-cidr').fill(address)
    await page.locator('#network-description').fill('Internal services')
    await page.getByRole('button', { name: 'Save range' }).click()
    await expect(page.getByRole('button', { name: 'Disable', exact: true })).toBeVisible()
    const [rule] = (await system.listPluginNetworkRules({ tenantId }, caller)).rules
    expect(rule?.description).toBe('Internal services')
    expect(rule?.cidr).toBe(`${address}/32`)
    await verify(true)
    // A new version needs its credential grant but no additional network approval.
    const identity = { package: plugin.package, version: '1.1.0' }
    const upgrade = await plugins.uploadPlugin({ manifestJson: JSON.stringify({ ...manifest, version: identity.version }), component: readFileSync(join(cwd, 'network.wasm')) }, caller)
    const offers = await plugins.listPluginCredentials(identity, caller)
    const link = offers.candidates.find(c => c.id === credential.id)
    if (!link || link.reason) throw new Error(link?.reason || 'Expected a reusable credential')
    await plugins.setPluginActivation({ ...identity, installation: offers.installation, enabled: true, hosts, acknowledgeUnsigned: true,
      approvedTypes: [link.targetType], changes: [{ id: link.id, targetType: link.targetType, revision: link.revision, grant: true }] }, caller)
    const beforeUpgrade = hits().length
    const { jobId } = await credentials.testDraftCredential({ credentialId: credential.id, type: link.targetType, fields: { origin } }, caller)
    let status = ''
    for await (const { job } of credentials.watchCredentialJob({ jobId }, caller)) {
      if (job?.status === 'failed' || job?.status === 'succeeded') {
        status = job.status
        break
      }
    }
    expect(status).toBe('succeeded')
    const upgradedKind = upgrade.plugin?.kinds[0]
    if (!upgradedKind) throw new Error('Missing upgraded plugin')
    const upgraded = await runs.startRun({ flowId: flow.id, draft: { ...flow, nodes: flow.nodes.map(node =>
      node.id === 'call' ? { ...node, type: upgradedKind } : node) } }, caller)
    await expect.poll(async () => (await runs.getRun({ runId: upgraded.runId }, caller)).state?.run?.status).toBe('succeeded')
    expect(hits().slice(beforeUpgrade)).toEqual(['/test', '/run'])
    const before = hits().length
    // The same address is allowed, but the certificate is valid only for the hostname.
    const invalidTls = await credentials.testDraftCredential({ type, fields: { origin: ipOrigin, token: 'network-fixture' } }, caller)
    let tlsFailure = ''
    for await (const { job } of credentials.watchCredentialJob({ jobId: invalidTls.jobId }, caller)) {
      if (job?.status === 'failed' || job?.status === 'succeeded') {
        tlsFailure = job.error
        break
      }
    }
    expect(tlsFailure).toContain('plugin HTTP request failed')
    expect(hits()).toHaveLength(before)
    const redirect = await runs.startRun({ flowId: flow.id, draft: { ...flow, nodes: flow.nodes.map(node =>
      node.id === 'call' ? { ...node, configJson: JSON.stringify({ exercise: 'http', url: `${origin}/redirect`, credential: credential.id }) } : node) } }, caller)
    await expect.poll(async () => (await runs.getRun({ runId: redirect.runId }, caller)).state?.run?.status).toBe('succeeded')
    expect(hits().slice(before)).toEqual(['/redirect'])
    const exit = once(active, 'exit')
    active.kill()
    await exit
    await verify(false, async () => {
      await system.savePluginNetworkRule({ tenantId, rule: { ...rule, enabled: false } }, caller)
      active = worker('plugin-b')
    })
    const disabled = (await system.listPluginNetworkRules({ tenantId }, caller)).rules[0]
    const enabled = await system.savePluginNetworkRule({ tenantId, rule: { ...disabled, enabled: true } }, caller)
    await verify(true)
    await system.deletePluginNetworkRule({ tenantId, revision: enabled.rule?.revision }, caller)
    await verify(false)
  } finally {
    active.kill()
    execFileSync('docker', ['rm', '-f', endpoint])
  }
})
