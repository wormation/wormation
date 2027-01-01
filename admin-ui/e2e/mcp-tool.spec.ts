import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { resolve } from 'node:path'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { createTestTransport } from './transport'

test('pick an MCP tool, map its arguments, run it and create the same node over MCP', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const credentials = createClient(CredentialService, transport)
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const name = 'Node Smoke Tests · MCP fixture'
  const { credential } = await credentials.createCredential({
    name, type: 'mcpServer', fields: { baseUrl: 'http://127.0.0.1:18382/mcp' },
  }, caller)
  if (!credential) throw new Error('Expected an MCP credential')
  const calls = async () => Number(await (await page.request.get('http://127.0.0.1:18382/mcp/count')).text())
  const before = await calls()

  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('input[type="file"]').setInputFiles({
    name: 'mcp-tool.json', mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify({
      name: 'MCP tool call', nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'call', type: 'integration.mcpTool', x: 300, configJson: JSON.stringify({
          credential: credential.id, arguments: '{}', tool: { name: 'retired', description: 'Old tool', schema: { type: 'object' } },
        }) },
      ], edges: [{ from: 'start', to: 'call' }],
    })),
  })
  await expect(page).toHaveURL(/\/flows\/[^/]+$/)
  const node = page.locator('.rm-node').filter({ hasText: 'MCP Tool Call' })
  await node.dblclick()
  await expect(page.getByText('Old tool')).toBeVisible()
  await page.getByRole('button', { name: 'Find tools' }).click()
  await expect(page.getByText('The server no longer lists this tool.')).toBeVisible()
  await page.getByRole('combobox', { name: 'Tool', exact: true }).or(page.getByRole('button', { name: 'Tool', exact: true })).click()
  await page.getByRole('option', { name: 'lookup' }).click()
  await expect(page.getByText('The server does not mark this tool as read-only.')).toBeVisible()
  await expect(page.locator('#call-arguments')).toContainText('{{ $json.order }}')
  // Typed expressions are evaluated, not kept as literal text.
  await page.locator('#call-arguments').click()
  await page.keyboard.press('ControlOrMeta+a')
  await page.keyboard.insertText('{"order":"{{ $json.order }}"}')
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node.dblclick()
  await expect(page.getByText('Check the order status')).toBeVisible()
  await expect(page.locator('#call-arguments')).toContainText('{{ $json.order }}')

  const flowId = new URL(page.url()).pathname.split('/').at(-1)
  if (!flowId) throw new Error('Expected a flow ID')
  const execute = async (id: string, inputJson: string, nodeId = 'call') => {
    const { runId } = await runs.startRun({ flowId: id, inputJson }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 15000 }).toBe('succeeded')
    return (await runs.getNodeData({ runId, nodeId, side: DataSide.OUTPUT }, caller)).itemsJson
  }
  expect(await execute(flowId, '[{"order":8},{"order":8}]')).toContain('Ready to collect')
  expect(await calls()).toBe(before + 2)

  const issued = await createClient(AuthService, transport).issueApiToken({
    name: 'MCP tool call', scopes: ['flows:read', 'flows:write', 'credentials:read'],
  }, caller)
  const mcp = async (tool: string, args: Record<string, unknown>) => {
    const response = await page.request.post('/mcp', {
      headers: { Authorization: `Bearer ${issued.token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
      data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: tool, arguments: args } },
    })
    return (await response.json()).result
  }
  const [found] = (await mcp('discover_mcp_tools', { id: credential.id })).structuredContent.tools
  const created = await mcp('create_flow', {
    name: 'MCP tool call from an agent', operations: [
      { op: 'add_node', type: 'integration.mcpTool', id: 'call', config: {
        credential: credential.id, tool: { name: found.name, description: found.description, schema: found.schema }, arguments: '{"order":8}',
      } },
      { op: 'connect', from: 'start', to: 'call' },
    ],
  })
  expect(created.isError, JSON.stringify(created)).not.toBe(true)
  const { flows: saved } = await flows.listFlows({}, caller)
  const agentFlow = saved.find(flow => flow.name === 'MCP tool call from an agent')
  if (!agentFlow) throw new Error('Expected the flow created over MCP')
  expect(await execute(agentFlow.id, '{}')).toContain('Ready to collect')

  await page.goto('/admin/settings/environments')
  await page.locator('input[type="file"]').setInputFiles(resolve(import.meta.dirname, '../../examples/node-smoke-tests/66-mcp-tool-call.json'))
  await page.getByRole('button', { name: 'Import bundle' }).click()
  await page.getByRole('link', { name: 'Open imported draft' }).click()
  await expect(page).toHaveURL(/\/flows\/[^/]+$/)
  const example = new URL(page.url()).pathname.split('/').at(-1) ?? ''
  expect(await execute(example, '{}', 'lookup')).toContain('Ready to collect')

  const { checkId } = await credentials.discoverMcpTools({ credentialId: credential.id }, caller)
  expect((await credentials.checkMcpBindings({ credentialId: credential.id, checkId }, caller)).changes).toEqual([])
})
