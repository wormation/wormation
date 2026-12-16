import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { readFileSync } from 'node:fs'
import { createServer } from 'node:https'
import { dirname, join } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { createGrpcWebTransport } from '@connectrpc/connect-web'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'

// Use only a disposable field containing the public test markers below.
test('Connect rotation across two workers with reflected HTTP authorization', async ({ baseURL }) => {
  const { E2E_RUNTIME: cwd, E2E_SERVER, E2E_DATABASE_URL, E2E_DRILL_KEY, E2E_CONNECT_DRILL: mode } = process.env
  test.skip(!mode, 'E2E_CONNECT_DRILL=fixture or live; requires trusted mkcert')
  test.setTimeout(240000)
  if (!cwd || !E2E_SERVER || !baseURL || !E2E_DRILL_KEY) throw new Error('Missing isolated test environment')
  const required = (name: string) => {
    const value = process.env[name]
    if (!value) throw new Error(`Missing ${name}`)
    return value
  }
  const fixture = mode === 'fixture'
  const origin = 'https://127.0.0.1:19451'
  const upstream = fixture ? origin : required('OP_CONNECT_HOST')
  const secret = fixture ? 'connect-fixture-token' : required('OP_CONNECT_TOKEN')
  const connect = fixture ? { vaultId: 'a'.repeat(26), itemId: 'b'.repeat(26), fieldId: 'password' }
    : { vaultId: required('E2E_CONNECT_VAULT'), itemId: required('E2E_CONNECT_ITEM'), fieldId: required('E2E_CONNECT_FIELD') }
  execFileSync('mkcert', ['-cert-file', 'fixture.crt', '-key-file', 'fixture.key', '127.0.0.1'], { cwd })
  let marker = 'wormation-rotation-initial'
  let reads = 0
  let calls = 0
  const endpoint = createServer({ cert: readFileSync(`${cwd}/fixture.crt`), key: readFileSync(`${cwd}/fixture.key`) }, (req, res) => {
    res.setHeader('content-type', 'application/json')
    if (fixture && req.url === `/v1/vaults/${connect.vaultId}/items/${connect.itemId}` && req.headers.authorization === `Bearer ${secret}`) {
      reads++
      res.end(JSON.stringify({ fields: [{ id: 'password', value: marker }, { id: 'other', value: 'sibling-marker' }] }))
    } else if (fixture && req.url === '/v1/auth/approle/login' && req.method === 'POST') {
      res.end(JSON.stringify({ auth: { client_token: 'approle-token' } }))
    } else if (fixture && req.url === '/v1/secret/data/orders' && ['vault-token', 'approle-token'].includes(String(req.headers['x-vault-token']))) {
      res.end(JSON.stringify({ data: { data: { token: marker } } }))
    } else if (req.url === '/protected' && req.headers.authorization === `Bearer ${marker}`) {
      calls++
      res.end(JSON.stringify({ reflected: req.headers.authorization }))
    } else res.writeHead(403).end()
  })
  const transport = createGrpcWebTransport({ baseUrl: baseURL })
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}`, 'x-wormation-node-versions': '1' } }
  const api = createClient(CredentialService, transport)
  const runs = createClient(RunService, transport)
  const worker = (id: string) => spawn(join(dirname(E2E_SERVER), 'wormation-worker'), [], {
    cwd, stdio: 'inherit', env: { DATABASE_URL: E2E_DATABASE_URL, WORMATION_CREDENTIALS_PRIVATE_KEY: E2E_DRILL_KEY,
      WORMATION_SECRET_MANAGER_PRIVATE_ORIGINS: upstream, WORMATION_WORKER_ID: id, WORMATION_WORKER_POLL_SECS: '1' },
  })
  endpoint.listen(19451, '127.0.0.1')
  await once(endpoint, 'listening')
  let active = worker('connect-a')
  try {
    if (fixture) {
      for (const provider of ['vault', 'openbao']) {
        const role = provider === 'openbao'
        const result = await api.checkSecretManager({
          draft: {
            manager: { name: provider, provider, origin, mount: 'secret', authMount: role ? 'approle' : '' },
            roleId: role ? 'role' : '', secret: role ? 'role-secret' : 'vault-token',
          },
          path: 'orders', key: 'token',
        }, caller)
        expect(result.result).toBe('Key is readable')
      }
    }
    const { manager } = await api.saveSecretManager({ manager: { name: 'Rotation', provider: 'onepassword', origin: upstream }, secret }, caller)
    if (!manager) throw new Error('No manager')
    const check = await api.checkSecretManager({ draft: { manager }, connect }, caller)
    expect(check.result).toBe('Field is readable')
    const draft = { type: 'httpBearer', fields: { origin, testPath: '/protected' },
      managedFields: { token: { managerId: manager.id, label: 'Approved', connect } } }
    const verify = async () => {
      const { jobId } = await api.testDraftCredential(draft, caller)
      for await (const { job } of api.watchCredentialJob({ jobId }, caller)) {
        if (job?.status === 'succeeded') return true
        if (job?.status === 'failed') return false
      }
      return false
    }
    expect(await verify()).toBe(true)
    expect((await api.listSecretManagers({}, caller)).references).toHaveLength(0)
    const { credential } = await api.createCredential({ name: 'Managed HTTP', ...draft }, caller)
    const id = credential?.managedFields.token?.id
    if (!id || !credential) throw new Error('Missing approved reference')
    const { app } = await api.createOAuthApp({ providerId: 'custom', name: 'Managed OAuth', clientId: 'client', managedFields: { clientSecret: { id } } }, caller)
    expect(app?.managedFields.clientSecret?.id).toBe(id)
    const { flow } = await createClient(FlowService, transport).saveFlow({ flow: { name: 'Rotate', nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'call', type: 'core.http', configJson: JSON.stringify({ url: `${origin}/protected`, authMode: 'credential', credential: credential.id }) },
    ], edges: [{ from: 'start', to: 'call' }] } }, caller)
    if (!flow) throw new Error('Missing flow')
    async function run() {
      const before = calls
      const { runId } = await runs.startRun({ flowId: flow?.id, draft: flow }, caller)
      await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 15000 }).toBe('succeeded')
      expect(calls).toBe(before + 1)
      const output = await runs.getNodeData({ runId, nodeId: 'call', side: DataSide.OUTPUT }, caller)
      expect(output.itemsJson).toContain('reflected')
      expect(output.itemsJson.includes(marker) || output.itemsJson.includes('sibling-marker')).toBe(false)
    }
    await run()
    const exit = once(active, 'exit')
    active.kill()
    await exit
    marker = 'wormation-rotation-updated'
    active = worker('connect-b')
    if (!fixture) console.info('Rotate the disposable field to wormation-rotation-updated now.')
    await expect.poll(verify, { timeout: 150000, intervals: [3000] }).toBe(true)
    await run()
    if (fixture) expect(reads).toBe(5)
  } finally {
    active.kill()
    endpoint.closeAllConnections()
    endpoint.close()
  }
})
