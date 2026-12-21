import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { readFileSync } from 'node:fs'
import { createServer } from 'node:https'
import { dirname, join } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

// Requires a trusted local mkcert CA. Runs only with the isolated Connect fixture.
test('managed incoming webhook secret rotates across workers without changing the flow', async ({ baseURL, request }) => {
  const { E2E_RUNTIME: cwd, E2E_SERVER, E2E_DATABASE_URL, E2E_DRILL_KEY, E2E_CONNECT_DRILL: mode } = process.env
  test.skip(mode !== 'fixture', 'Requires E2E_CONNECT_DRILL=fixture and trusted mkcert')
  test.setTimeout(180000)
  if (!cwd || !E2E_SERVER || !baseURL || !E2E_DRILL_KEY) throw new Error('Missing isolated test environment')
  const origin = 'https://127.0.0.1:19451'
  const connect = { vaultId: 'a'.repeat(26), itemId: 'b'.repeat(26), fieldId: 'password' }
  execFileSync('mkcert', ['-cert-file', 'fixture.crt', '-key-file', 'fixture.key', '127.0.0.1'], { cwd })
  let marker = 'wormation-webhook-initial'
  const endpoint = createServer({ cert: readFileSync(`${cwd}/fixture.crt`), key: readFileSync(`${cwd}/fixture.key`) }, (req, res) => {
    res.setHeader('content-type', 'application/json')
    if (req.url === `/v1/vaults/${connect.vaultId}/items/${connect.itemId}` && req.headers.authorization === 'Bearer connect-fixture-token') {
      res.end(JSON.stringify({ fields: [{ id: 'password', value: marker }] }))
    } else res.writeHead(403).end()
  })
  endpoint.listen(19451, '127.0.0.1')
  await once(endpoint, 'listening')
  const worker = (id: string) => spawn(join(dirname(E2E_SERVER), 'wormation-worker'), [], {
    cwd, stdio: 'inherit', env: {
      DATABASE_URL: E2E_DATABASE_URL, WORMATION_CREDENTIALS_PRIVATE_KEY: E2E_DRILL_KEY,
      WORMATION_SECRET_MANAGER_PRIVATE_ORIGINS: origin, WORMATION_WORKER_ID: id, WORMATION_WORKER_POLL_SECS: '1',
    },
  })
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const api = createClient(CredentialService, transport)
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const runs = createClient(RunService, transport)
  let active = worker('webhook-secret-a')
  try {
    const { manager } = await api.saveSecretManager({
      manager: { name: 'Webhook fixture', provider: 'onepassword', origin }, secret: 'connect-fixture-token',
    }, caller)
    if (!manager) throw new Error('Missing secret manager')
    const { credential } = await api.createCredential({
      name: 'Managed incoming webhook', type: 'webhookHeader', fields: { header: 'X-Wormation-Key' },
      managedFields: { value: { managerId: manager.id, connect, label: 'Orders webhook' } },
    }, caller)
    if (!credential) throw new Error('Missing webhook credential')
    const path = 'managed-webhook-rotation'
    const { flow } = await flows.saveFlow({ flow: {
      name: 'Managed webhook rotation',
      nodes: [
        { id: 'web', name: 'Orders', type: 'trigger.webhook', configJson: JSON.stringify({
          path, methods: ['POST'], auth: 'credential', credential: credential.id, responseMode: 'immediately',
        }) },
      ],
      edges: [],
    } }, caller)
    if (!flow) throw new Error('Missing webhook flow')
    const publication = await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
    await versions.setFlowActive({ flowId: flow.id, enabled: true, expectedPublishedVersion: publication.flow?.publishedVersion }, caller)
    const ready = async () => {
      const listed = await api.listCredentials({}, caller)
      return listed.credentials.find((row) => row.id === credential.id)?.webhookVerification?.state
    }
    await expect.poll(ready, { timeout: 15000, intervals: [300] }).toBe('ready')
    const send = (secret?: string) => request.post(`http://127.0.0.1:18380/webhook/default/${path}`, {
      data: { order: 42 }, headers: secret ? { 'X-Wormation-Key': secret } : {},
    })
    expect((await send()).status()).toBe(401)
    expect((await send(marker)).status()).toBe(202)

    const exit = once(active, 'exit')
    active.kill()
    await exit
    marker = 'wormation-webhook-rotated'
    active = worker('webhook-secret-b')
    const rotated = await send(marker)
    expect(rotated.status()).toBe(202)
    expect((await send('wormation-webhook-initial')).status()).toBe(401)
    await expect.poll(ready, { timeout: 5000, intervals: [200] }).toBe('ready')

    const { runs: listedRuns } = await runs.listRuns({ flowId: flow.id }, caller)
    expect(listedRuns.length).toBeGreaterThan(0)
    const input = await runs.getNodeData({ runId: listedRuns[0]!.id, nodeId: 'web', side: DataSide.INPUT, sourcePort: 'event' }, caller)
    expect(input.itemsJson).not.toContain('X-Wormation-Key')
    expect(input.itemsJson).not.toContain('wormation-webhook-rotated')
  } finally {
    active.kill()
    endpoint.closeAllConnections()
    endpoint.close()
  }
})
