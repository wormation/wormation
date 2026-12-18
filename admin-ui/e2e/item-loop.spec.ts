import { createServer } from 'node:http'
import { once } from 'node:events'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'

test('editor and MCP runs send four bulk bodies and deliver one ordered summary', async ({ baseURL, request }) => {
  if (!baseURL) throw new Error('Missing base URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const input = Array.from({ length: 20 }, (_, id) => ({ id }))
  const expected = [0, 5, 10, 15].map(i => input.slice(i, i + 5))
  const bodies: unknown[] = []
  const server = createServer(async (req, res) => {
    let body = ''
    for await (const chunk of req.setEncoding('utf8')) body += chunk
    bodies.push(JSON.parse(body))
    res.writeHead(200, { 'content-type': 'application/json' }).end(body)
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  try {
    const address = server.address()
    if (!address || typeof address === 'string') throw new Error('Missing fixture address')
    const { flow: child } = await flows.saveFlow({ flow: {
      name: `Bulk ${crypto.randomUUID()}`,
      nodes: [
        { id: 'batch', type: 'trigger.subflow' },
        { id: 'group', type: 'core.aggregate' },
        { id: 'send', type: 'core.http', configJson: JSON.stringify({
          url: `http://127.0.0.1:${address.port}/items`, method: 'POST', bodyType: 'json', body: '{{ $json.items }}',
        }) },
      ],
      edges: [{ from: 'batch', to: 'group' }, { from: 'group', to: 'send' }],
    } }, caller)
    if (!child) throw new Error('Missing child')
    const { flow } = await flows.saveFlow({ flow: {
      name: `Loop ${crypto.randomUUID()}`,
      nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'loop', type: 'core.executeFlow', configJson: JSON.stringify({
          mode: 'batches', flowId: child.id, batchSize: 5, collectResults: true,
        }) },
        { id: 'done', type: 'core.noop' },
      ],
      edges: [{ from: 'start', to: 'loop' }, { from: 'loop', to: 'done' }],
    } }, caller)
    if (!flow) throw new Error('Missing parent')
    async function check(runId: string) {
      await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 10000 }).toBe('succeeded')
      const data = await runs.getNodeData({ runId, nodeId: 'done', side: DataSide.OUTPUT }, caller)
      expect(bodies.splice(0)).toEqual(expected)
      expect(JSON.parse(data.itemsJson)).toMatchObject([{
        items: 20, batches: 4, succeeded: 4, failed: 0, results: expected.map(body => ({ body })),
      }])
    }
    const editor = await runs.startRun({ flowId: flow.id, draft: flow, inputJson: JSON.stringify(input) }, caller)
    await check(editor.runId)
    const api = await auth.issueApiToken({ name: 'Batch test', scopes: ['runs:execute', 'runs:read'] }, caller)
    const response = await request.post('http://127.0.0.1:18380/mcp', {
      headers: { Authorization: `Bearer ${api.token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
      data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'run_flow', arguments: { flow_id: flow.id, input } } },
    })
    const result: unknown = await response.json()
    if (!result || typeof result !== 'object' || !('result' in result)
      || !result.result || typeof result.result !== 'object' || !('structuredContent' in result.result)
      || !result.result.structuredContent || typeof result.result.structuredContent !== 'object'
      || !('run_id' in result.result.structuredContent) || typeof result.result.structuredContent.run_id !== 'string') {
      throw new Error(`Unexpected run_flow response: ${JSON.stringify(result)}`)
    }
    await check(result.result.structuredContent.run_id)
  } finally {
    server.close()
  }
})
