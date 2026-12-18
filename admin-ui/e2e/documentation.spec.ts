import { createServer } from 'node:http'
import { once } from 'node:events'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { ApprovalDecision, DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import first from '../../docs/modules/tutorials/attachments/01-start-edit-fields-no-operation-and-log.json' with { type: 'json' }
import compare from '../../docs/modules/tutorials/attachments/05-merge-and-compare-datasets.json' with { type: 'json' }
import approval from '../../docs/modules/tutorials/attachments/09-wait-and-approval.json' with { type: 'json' }
import echo from '../../docs/modules/tutorials/attachments/11-webhook-and-respond-to-webhook.json' with { type: 'json' }

test('run the downloadable tutorials and validate structured output', async ({ baseURL, request }) => {
  test.setTimeout(75000)
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const email = 'smoke@example.test'
  const { token } = await createClient(AuthService, transport).login({ email, password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  async function save(bundle: typeof first | typeof compare | typeof approval | typeof echo) {
    const { name, definition } = bundle.flows[0]
    const { flow } = await flows.saveFlow({ flow: {
      name, nodes: definition.nodes.map(({ id, type, config }) => ({
        id, type, configJson: JSON.stringify(config).replace('approver@example.invalid', email),
      })),
      edges: definition.edges.map(edge => ({
        from: edge.from, to: edge.to, fromPort: 'from_port' in edge ? edge.from_port : '',
        toPort: 'to_port' in edge ? edge.to_port : '',
      })),
    } }, caller)
    if (!flow) throw new Error(name)
    return flow
  }
  async function output(runId: string, nodeId: string) {
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 25000 }).toBe('succeeded')
    return runs.getNodeData({ runId, nodeId, side: DataSide.OUTPUT }, caller)
  }
  const start = async (flowId: string) => (await runs.startRun({ flowId }, caller)).runId
  const firstRun = await start((await save(first)).id)
  expect(JSON.parse((await output(firstRun, 'log')).itemsJson)).toMatchObject([{ qty: 2, ready: true }])
  const reconciliation = await start((await save(compare)).id)
  expect(JSON.parse((await output(reconciliation, 'merge')).itemsJson)).toHaveLength(6)
  const { sources } = await output(reconciliation, 'compare')
  expect(Object.fromEntries(sources.map(s => [s.port, Number(s.itemCount)]))).toEqual({ leftOnly: 1, equal: 1, changed: 1, rightOnly: 1 })
  const draft = await save(echo)
  const { path } = await flows.listenForWebhook({ flowId: draft.id, nodeId: 'hook', draft }, caller)
  const post = () => request.post(new URL(path, 'http://127.0.0.1:18380').href, { data: { fixture: 'webhook' } })
  const response = await post()
  expect(response.status()).toBe(202)
  expect(response.headers()['x-wormation-test']).toBe('fixture')
  expect(await response.json()).toEqual({ fixture: 'webhook' })
  expect((await post()).ok()).toBe(false)
  const gate = await save(approval)
  for (const [port, decision] of [['approved', ApprovalDecision.APPROVE], ['rejected', ApprovalDecision.REJECT], ['timeout', undefined]] as const) {
    const runId = await start(gate.id)
    if (decision) {
      const task = async () => (await runs.listApprovals({ runId }, caller)).approvals[0]
      await expect.poll(task, { timeout: 10000 }).toBeDefined()
      await runs.decideApproval({ approvalId: (await task()).id, decision }, caller)
    }
    expect(JSON.parse((await output(runId, port)).itemsJson)).toHaveLength(1)
  }

  let content = '{"sku":"PEN","qty":2}'
  const provider = createServer((req, res) => {
    req.resume()
    res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ choices: [{ message: { content } }] }))
  }).listen(0, '127.0.0.1')
  try {
    await once(provider, 'listening')
    const address = provider.address()
    if (!address || typeof address === 'string') throw new Error('Missing provider')
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: 'Docs provider', type: 'openAiApi', fields: { apiKey: 'fixture', model: 'fixture', baseUrl: `http://127.0.0.1:${address.port}/v1` },
    }, caller)
    const { flow } = await flows.saveFlow({ flow: {
      name: 'Extract an order', nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' }, {
        id: 'extract', type: 'ai.extract', configJson: JSON.stringify({
          credential: credential?.id, prompt: 'Order: PEN, quantity 2',
          outputSchema: { type: 'object', properties: { sku: { type: 'string' }, qty: { type: 'integer' } }, required: ['sku', 'qty'], additionalProperties: false },
        }),
      }], edges: [{ from: 'start', to: 'extract' }],
    } }, caller)
    if (!flow) throw new Error('Missing extraction')
    expect(JSON.parse((await output(await start(flow.id), 'extract')).itemsJson)).toEqual([{ sku: 'PEN', qty: 2 }])
    content = '{"qty":"invalid"}'
    const failed = await start(flow.id)
    await expect.poll(async () => (await runs.getRun({ runId: failed }, caller)).state?.run?.status).toBe('failed')
  } finally { provider.close() }
})
