import { execFileSync, spawn } from 'node:child_process'
import { lookup } from 'node:dns/promises'
import { once } from 'node:events'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:https'
import { hostname } from 'node:os'
import { dirname, join } from 'node:path'
import { Code, createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { SystemService } from '../src/gen/wormation/v1/system_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { createTestTransport } from './transport'

// E2E_PLUGIN_LINK=1 just test-e2e plugin-link.spec.ts
// Like plugin-network, needs a trusted mkcert CA and an RFC 1918 hostname.
test('link a pinned upload through Installed and reuse a duplicate private preview', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_PLUGIN_LINK !== '1', 'Opt-in local HTTPS and WASM fixture')
  test.setTimeout(180000)
  page.setDefaultTimeout(15000)
  const { E2E_RUNTIME: cwd, E2E_SERVER, E2E_DATABASE_URL, E2E_DRILL_KEY, E2E_POSTGRES } = process.env
  if (!cwd || !E2E_SERVER || !E2E_POSTGRES || !baseURL || !E2E_DRILL_KEY) throw new Error('Missing isolated test stack')
  const host = hostname().toLowerCase()
  const { address } = await lookup(host, { family: 4 })
  expect(address).toMatch(/^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/)
  execFileSync('mkcert', ['-cert-file', 'fixture.crt', '-key-file', 'fixture.key', host, '127.0.0.1'], { cwd })
  const tls = { cert: readFileSync(join(cwd, 'fixture.crt')), key: readFileSync(join(cwd, 'fixture.key')) }
  const repo = join(cwd, 'repo')
  mkdirSync(join(repo, 'dist'), { recursive: true })
  const git = (...args: string[]) => execFileSync('git', args, {
    cwd: repo, env: { PATH: process.env.PATH, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' },
  })
  git('init', '-q', '--template=')
  const hits: string[] = []
  const destination = createServer(tls, (request, response) => {
    if (request.headers.authorization !== 'Bearer link-fixture') return response.writeHead(403).end()
    hits.push(request.url ?? '')
    response.end('{}')
  })
  const source = createServer(tls, async (request, response) => {
    if (request.method === 'GET') {
      response.write('001e# service=git-upload-pack\n0000')
      return response.end(git('upload-pack', '--stateless-rpc', '--advertise-refs', '.'))
    }
    const body: Buffer[] = []
    for await (const chunk of request) body.push(chunk)
    response.end(execFileSync('git', ['upload-pack', '--stateless-rpc', '.'], { cwd: repo, input: Buffer.concat(body) }))
  })
  const listen = async (server: typeof source, ip: string) => {
    server.listen(0, ip)
    await once(server, 'listening')
    const bound = server.address()
    if (!bound || typeof bound === 'string') throw new Error('Missing port')
    return bound.port
  }
  const gitRoot = `https://127.0.0.1:${await listen(source, '127.0.0.1')}`
  const authority = `${host}:${await listen(destination, address)}`
  const origin = `https://${authority}`
  const worker = spawn(join(dirname(E2E_SERVER), 'wormation-worker'), [], {
    cwd, stdio: 'inherit', env: { PATH: process.env.PATH, HOME: process.env.HOME, DATABASE_URL: E2E_DATABASE_URL,
      WORMATION_PLUGIN_GIT_ORIGINS: gitRoot, WORMATION_CREDENTIALS_PRIVATE_KEY: E2E_DRILL_KEY,
      WORMATION_WORKER_ID: 'link-worker', WORMATION_WORKER_POLL_SECS: '1' },
  })
  try {
    const transport = createTestTransport(baseURL)
    const login = { email: 'smoke@example.test', password: 'browser-smoke-password' }
    const { token } = await createClient(AuthService, transport).login(login)
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const plugins = createClient(PluginService, transport)
    const credentials = createClient(CredentialService, transport)
    const flows = createClient(FlowService, transport)
    const runs = createClient(RunService, transport)
    const system = createClient(SystemService, transport)
    const tenantId = (await createClient(TeamService, transport).listInstallationTenants({}, caller)).tenants[0]?.id
    if (!tenantId) throw new Error('Missing tenant')
    await expect.poll(async () => (await system.listWorkers({}, caller)).workers.length, { timeout: 20000 }).toBe(1)
    await system.savePluginNetworkRule({ tenantId, rule: { enabled: true, cidr: address, description: 'Test destination' } }, caller)
    const component = readFileSync(join(cwd, 'link.wasm'))
    const manifest = {
      id: 'linktest', version: '1.0.0', kinds: ['example.greeting', 'example.hello'], hosts_from_credentials: true,
      hosts: [authority, 'unused.example.org'],
      credential_types: [{ id: 'token', label: 'Fixture token', fields: [{ name: 'token', label: 'Token', secret: true }],
        auth: { kind: 'bearer', token: 'token' } }],
      credential_bindings: [{ type: 'token', kinds: ['example.hello'] }],
    }
    const publish = (version: string, wasm = component, hosts = manifest.hosts) => {
      writeFileSync(join(repo, 'dist/plugin.wormation-plugin'), JSON.stringify({
        manifest: { ...manifest, version, hosts }, component: wasm.toString('base64'),
      }))
      git('add', 'dist')
      git('-c', 'user.name=Christian Münch', '-c', 'user.email=christian@muench.dev', 'commit', '-qm', `test: fixture ${version}`)
      git('tag', `v${version}`)
    }
    publish('1.0.0')
    publish('2.0.0')
    const { id } = await plugins.savePluginSource({ source: { package: manifest.id, name: 'Internal', repository: `${gitRoot}/repo.git` } }, caller)
    const upload = async (version: string) => {
      const { plugin } = await plugins.uploadPlugin({ manifestJson: JSON.stringify({ ...manifest, version }), component }, caller)
      if (!plugin) throw new Error('Upload failed')
      return plugin
    }
    const previous = await upload('0.9.0')
    const type = previous.credentialRequests[0]?.id
    if (!type) throw new Error('Missing credential request')
    await plugins.setPluginActivation({ package: manifest.id, version: previous.version, enabled: true, hosts: [authority], approvedTypes: [type] }, caller)
    const { credential } = await credentials.createCredential({ name: 'Linked', type, fields: { origin, token: 'link-fixture' } }, caller)
    if (!credential) throw new Error('Missing credential')
    const plugin = await upload(manifest.version)
    const identity = { package: plugin.package, version: plugin.version, installation: plugin.installation }
    const link = (await plugins.listPluginCredentials(identity, caller)).candidates.find(c => c.id === credential.id)
    if (!link || link.reason) throw new Error(link?.reason || 'Missing credential link')
    await plugins.setPluginActivation({ ...identity, enabled: true, hosts: [authority], approvedTypes: [link.targetType],
      acknowledgeUnsigned: true, changes: [{ id: link.id, targetType: link.targetType, revision: link.revision, grant: true }] }, caller)
    const requests = []
    for (const name of ['Morning', 'Evening']) {
      const { flow } = await flows.saveFlow({ flow: { name, enabled: true, nodes: [
        { id: 'start', type: 'trigger.start', configJson: '{}' },
        { id: 'greet', type: plugin.kinds[0], configJson: '{}' },
        { id: 'call', type: plugin.kinds[1], configJson: JSON.stringify({ exercise: 'http', url: `${origin}/run`, credential: credential.id }) },
      ], edges: [{ from: 'start', to: 'greet' }, { from: 'greet', to: 'call' }] } }, caller)
      if (!flow?.publishedVersion) throw new Error('Missing publication')
      requests.push(flow.id)
    }
    const sql = (statement: string) => execFileSync('docker', ['exec', E2E_POSTGRES, 'psql', '-At', '-v', 'ON_ERROR_STOP=1',
      '-U', 'wormation', '-c', statement], { encoding: 'utf8', maxBuffer: 8 * 1024 * 1024 }).trim()
    await page.goto('/admin/settings/plugins')
    await page.getByLabel('Email', { exact: true }).fill(login.email)
    await page.getByLabel('Password', { exact: true }).fill(login.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const row = page.locator(`#installation-${plugin.installation}`)
    const dialog = page.getByRole('dialog')
    const verify = async () => {
      await row.getByText('Link to Marketplace').click()
      await dialog.getByRole('combobox', { name: 'Source' }).selectOption(id)
      await dialog.getByText('Verify release').press('Enter')
      await expect(dialog.getByText('Link source', { exact: true })).toBeVisible({ timeout: 30000 })
    }
    await page.setViewportSize({ width: 390, height: 844 })
    await verify()
    await dialog.getByText('Show details').press('Enter')
    expect(await dialog.evaluate(el => Array.from(el.querySelectorAll('dl, dd, details, p')).every(
      item => item.scrollWidth <= item.clientWidth + 1,
    ))).toBe(true)
    await expect(dialog.getByRole('button', { name: 'Link source' })).toBeInViewport()
    await page.keyboard.press('Escape')
    await page.setViewportSize({ width: 1280, height: 900 })
    await expect(row.getByText('Uploaded package', { exact: false })).toBeVisible()
    const previewId = sql(`SELECT id FROM plugin_fetches WHERE tenant_id='${tenantId}' AND bundle IS NOT NULL`)
    await expect(plugins.linkPluginSource({ previewId, expectedInstallation: plugin.installation })).rejects.toMatchObject({ code: Code.Unauthenticated })
    await expect(plugins.installPlugin({ previewId }, caller)).rejects.toMatchObject({ code: Code.AlreadyExists })
    await verify()
    await expect(dialog.getByText(/4 nodes in 2 flows/)).toBeVisible()
    const snapshot = () => sql(`SELECT to_jsonb(p)-'provenance' FROM plugin_versions p WHERE tenant_id='${tenantId}' ORDER BY installation;
      SELECT to_jsonb(l) FROM plugin_credential_links l WHERE tenant_id='${tenantId}';
      SELECT to_jsonb(f) FROM flows f WHERE tenant_id='${tenantId}' ORDER BY id;
      SELECT to_jsonb(v) FROM flow_versions v WHERE tenant_id='${tenantId}' ORDER BY flow_id,version;
      SELECT definition FROM runs WHERE tenant_id='${tenantId}' ORDER BY id`)
    // Keep a queued snapshot through the link, then run with Git offline.
    worker.kill('SIGSTOP')
    const { runId } = await runs.startRun({ flowId: requests[0] }, caller)
    const before = snapshot()
    await dialog.getByText('Link source', { exact: true }).press('Enter')
    await expect(row).toBeFocused({ timeout: 15000 })
    expect(snapshot()).toBe(before)
    expect(sql(`SELECT details FROM audit_events WHERE tenant_id='${tenantId}' AND action='plugin.source.link'`)).not.toContain(gitRoot)
    await new Promise<void>(resolve => source.close(() => resolve()))
    worker.kill('SIGCONT')
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 20000 }).toBe('succeeded')
    expect(hits).toEqual(['/run'])
    source.listen(Number(new URL(gitRoot).port), '127.0.0.1')
    await once(source, 'listening')
    await row.getByRole('button', { name: /Check for updates/ }).click()
    await expect(page.getByText(/linktest v2.0.0/)).toBeVisible({ timeout: 15000 })
    expect((await plugins.listPlugins({}, caller)).plugins).toHaveLength(2)
    await page.getByRole('button', { name: 'Preview', exact: true }).last().click()
    await expect(dialog.getByText('Already linked')).toBeVisible({ timeout: 20000 })
    await dialog.getByText('Close', { exact: true }).first().click()
    await upload('2.0.0')
    await page.reload()
    await page.locator(`#installation-${plugin.installation}`).getByRole('button', { name: /Check for updates/ }).click()
    await page.getByRole('button', { name: 'Preview', exact: true }).first().click()
    await dialog.getByText('Link existing installation').click({ timeout: 20000 })
    await dialog.getByText('Link source', { exact: true }).click()
    await expect(page.getByRole('button', { name: /Check for updates for linktest 2.0.0/ })).toBeVisible()

    // Keep the component identical for one mismatch. For the other, add a
    // valid empty WASM custom section while preserving the original manifest.
    publish('0.9.0', component, [authority])
    publish('0.8.0', Buffer.concat([component, Buffer.from([0, 2, 1, 120])]))
    await upload('0.8.0')
    await page.reload()
    const linked = snapshot()
    await row.getByRole('button', { name: /Check for updates/ }).click()
    for (const [version, reason] of [['0.9.0', 'Manifest differs'], ['0.8.0', 'Digest differs']] as const) {
      await page.getByText(`linktest v${version}`, { exact: true }).locator('..').getByRole('button', { name: 'Preview' }).click()
      await expect(dialog.getByText(reason, { exact: false })).toBeVisible({ timeout: 20000 })
      await expect(dialog.getByRole('button', { name: 'Link source' })).toHaveCount(0)
      await page.keyboard.press('Escape')
    }
    expect(snapshot()).toBe(linked)
    expect(sql(`SELECT count(*) FROM plugin_fetches WHERE tenant_id='${tenantId}' AND source_id IS NULL`)).toBe('0')
    for (const cache of ['github_public_updates', 'github_topic_cache']) {
      expect(sql(`SELECT count(*) FROM ${cache} c WHERE to_jsonb(c)::text LIKE '%linktest%' OR to_jsonb(c)::text LIKE '%${gitRoot}%'`)).toBe('0')
    }
  } finally {
    worker.kill('SIGCONT')
    worker.kill()
    source.close()
    destination.close()
  }
})
