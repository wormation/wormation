import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { port, serve } from './grpc-fixture.mjs'
import { createTestTransport } from './transport'

const url = `http://127.0.0.1:${port}`
const proto = resolve(import.meta.dirname, 'orders.proto')

test('load a gRPC definition by reflection and upload, call the method and build it over MCP', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const server = serve()
  try {
    const transport = createTestTransport(baseURL)
    const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
    const { token } = await createClient(AuthService, transport).login(account)
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const flows = createClient(FlowService, transport)
    const runs = createClient(RunService, transport)
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: 'Order service', type: 'httpBearer', fields: { origin: url, token: 'grpc-e2e-token' },
    }, caller)
    if (!credential) throw new Error('Expected a credential')
    const execute = async (flowId: string, inputJson: string, nodeId: string): Promise<unknown> => {
      const { runId } = await runs.startRun({ flowId, inputJson }, caller)
      const state = async () => (await runs.getRun({ runId }, caller)).state
      await expect.poll(async () => (await state())?.run?.finishedAt, { timeout: 15000 }).toBeTruthy()
      expect((await state())?.run?.error).toBe('')
      return JSON.parse((await runs.getNodeData({ runId, nodeId, side: DataSide.OUTPUT }, caller)).itemsJson)
    }
    const flowId = () => new URL(page.url()).pathname.split('/').at(-1) ?? ''

    await page.goto('/admin/settings/environments')
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const importFlow = (path: string) => page.locator('input[type="file"]').setInputFiles(path)
    await importFlow(resolve(import.meta.dirname, '../../examples/node-smoke-tests/67-grpc-request.json'))
    await page.getByRole('button', { name: 'Import bundle' }).click()
    await page.getByRole('link', { name: 'Open imported draft' }).click()
    await expect(page).toHaveURL(/\/flows\/[^/]+$/)
    const id = flowId()
    expect(await execute(id, '{}', 'order')).toEqual([{ id: '7', status: 'ready' }])

    // Start over in the editor: no definition, a credential and a blank message.
    const node = page.locator('.rm-node').filter({ hasText: 'Get order 7' })
    await node.dblclick()
    const files = page.getByLabel('Service definition files')
    await expect(page.getByText('shop.v1.Orders/Get')).toBeVisible()
    await page.getByRole('button', { name: 'Load from server' }).click()
    await expect(page.getByText('Streaming methods are not available (1)')).toBeVisible()
    server.state.reflection = false
    await page.getByRole('button', { name: 'Load from server' }).click()
    await expect(page.getByRole('alert').filter({ hasText: 'does not offer reflection' })).toBeVisible()
    await files.setInputFiles({ name: 'broken.proto', mimeType: 'text/plain', buffer: Buffer.from('syntax = "proto3"; import "money.proto";') })
    await expect(page.getByRole('alert').filter({ hasText: 'missing import `money.proto`' })).toBeVisible()
    await files.setInputFiles(proto)
    await expect(page.getByText('missing import `money.proto`')).toBeHidden()
    await page.getByRole('button', { name: 'Method', exact: true }).click()
    await expect(page.getByRole('option')).toHaveText(['shop.v1.Orders/Get'])
    await page.keyboard.press('Escape')
    await page.locator('#order-message').click()
    await page.keyboard.press('ControlOrMeta+a')
    await page.keyboard.insertText('{"id": "{{ $json.order }}"}')
    await page.getByRole('button', { name: 'Add Metadata' }).click()
    await page.getByLabel('Name 1').fill('X-Note')
    await page.getByLabel('Value 1').fill('order {{ $json.order }}')
    await page.keyboard.press('Escape')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    await page.reload()
    await node.dblclick()
    await expect(page.getByText('shop.v1.Orders/Get')).toBeVisible()
    await expect(page.locator('#order-message')).toContainText('$json.order')
    // Reflection stays off, so the run uses only the saved definition.
    expect(await execute(id, '[{"order":1},{"order":2}]', 'order')).toEqual([{ id: '1', status: 'ready' }, { id: '2', status: 'ready' }])
    expect(server.state.calls.slice(-2).map(call => call.note)).toEqual(['order 1', 'order 2'])

    const issued = await createClient(AuthService, transport).issueApiToken({
      name: 'gRPC', scopes: ['flows:read', 'flows:write', 'credentials:read', 'runs:execute'],
    }, caller)
    const mcp = async (name: string, args: Record<string, unknown>) => {
      const response = await page.request.post('/mcp', {
        headers: { Authorization: `Bearer ${issued.token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
        data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } },
      })
      const { result, error } = await response.json()
      if (!result || result.isError) throw new Error(JSON.stringify(result ?? error))
      return result.structuredContent
    }
    server.state.reflection = true
    const job = await mcp('begin_grpc_reflection', { endpoint: url, credential_id: credential.id })
    await expect.poll(async () => (await mcp('get_grpc_reflection', { id: job.id })).methods).toEqual([
      { name: 'shop.v1.Orders/Get', streaming: false }, { name: 'shop.v1.Orders/Watch', streaming: true },
    ])
    const method = 'shop.v1.Orders/Get'
    const { config } = await mcp('get_grpc_reflection', { id: job.id, method })
    expect(config.message).toEqual({ id: '0', status: '' })
    const compiled = await mcp('compile_grpc_definition', { files: { 'orders.proto': await readFile(proto, 'utf8') }, method })
    expect(compiled.config).toEqual(config)
    await mcp('create_flow', { name: 'gRPC from an agent', operations: [
      { op: 'add_node', type: 'integration.grpc', id: 'order', config: { ...config, endpoint: url, credential: credential.id, message: { id: 9 } } },
      { op: 'connect', from: 'start', to: 'order' },
    ] })
    const created = (await flows.listFlows({}, caller)).flows.find(flow => flow.name === 'gRPC from an agent')
    if (!created) throw new Error('Expected the flow created over MCP')
    expect(await execute(created.id, '{}', 'order')).toEqual([{ id: '9', status: 'ready' }])
    expect(server.state.calls.map(call => call.authorization)).toEqual([undefined, undefined, undefined, 'Bearer grpc-e2e-token'])
  } finally {
    server.close()
  }
})

test('calls a server with a trusted certificate over TLS', async ({ baseURL }) => {
  // Reuses the short-lived certificate that the network fixture makes the worker trust.
  test.skip(process.env.E2E_NETWORK !== '1')
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const dir = process.env.E2E_RUNTIME
  const server = serve({ cert: await readFile(`${dir}/network.crt`), key: await readFile(`${dir}/network.key`) })
  try {
    const transport = createTestTransport(baseURL)
    const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const credentials = createClient(CredentialService, transport)
    const endpoint = `https://localhost:${port}`
    const { credential } = await credentials.createCredential({
      name: 'Order service over TLS', type: 'httpBearer', fields: { origin: endpoint, token: 'grpc-tls-token' },
    }, caller)
    if (!credential) throw new Error('Expected a credential')
    const { jobId } = await credentials.beginGrpcReflection({ endpoint, credentialId: credential.id }, caller)
    await expect.poll(async () => (await credentials.getGrpcReflection({ jobId }, caller)).definition?.methods.length).toBe(2)
    const { definition } = await credentials.getGrpcReflection({ jobId }, caller)
    const method = 'shop.v1.Orders/Get'
    const chosen = await credentials.inspectGrpcDefinition({ descriptor: definition?.descriptor, method }, caller)
    const runs = createClient(RunService, transport)
    const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
      name: 'gRPC over TLS', nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'order', type: 'integration.grpc', configJson: JSON.stringify({
          endpoint, credential: credential.id, schema: chosen.definition?.descriptor, method, message: { id: 7 },
        }) },
      ], edges: [{ from: 'start', to: 'order' }],
    } }, caller)
    if (!flow) throw new Error('Expected a flow')
    const { runId } = await runs.startRun({ flowId: flow.id, inputJson: '{}' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    expect(server.state.calls.map(call => call.authorization)).toEqual(['Bearer grpc-tls-token'])
  } finally {
    server.close()
  }
})
