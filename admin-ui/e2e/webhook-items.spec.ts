import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

test('Webhook v2 maps ten orders through the test and published URLs', async ({ baseURL, page, request }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const runs = createClient(RunService, transport)
  const orders = Array.from({ length: 10 }, (_, index) => ({ id: index + 10, body: [index], headers: 'customer' }))
  const api = 'http://127.0.0.1:18380'
  for (const raw of [false, true]) {
    const path = `ten-orders-${raw}`
    const { flow } = await flows.saveFlow({ flow: {
      name: path, settings: { dataPolicy: DataPolicy.FULL },
      nodes: [
        { id: 'web', name: 'Orders', type: 'trigger.webhook', behaviorVersion: 2, x: 100, y: 120,
          configJson: JSON.stringify({ path, useRawData: raw, responseMode: 'whenFinished' }) },
        { id: 'map', type: 'core.set', x: 350, y: 120, configJson: JSON.stringify({
          keepOnlySet: true, assignments: [
            { name: 'id', value: raw ? '{{ $json.id }}' : '{{ $json.body.id }}' },
            { name: 'index', value: '{{ $itemIndex }}' },
          ],
        }) },
      ],
      edges: [{ from: 'web', to: 'map' }],
    } }, caller)
    if (!flow) throw new Error('Missing saved Webhook')
    const flowId = flow.id
    const { path: listener } = await flows.listenForWebhook({ flowId, nodeId: 'web', draft: flow }, caller)
    const publication = await versions.publishFlow({ flowId, expectedDraftVersion: flow.draftVersion }, caller)
    await versions.setFlowActive({ flowId, enabled: true, expectedPublishedVersion: publication.flow?.publishedVersion }, caller)
    for (const route of [listener, `/webhook/default/${path}`]) {
      const response = await request.post(new URL(route, api).href, { data: orders })
      expect(response.status()).toBe(200)
      expect(await response.json()).toEqual({ id: 10, index: 0 })
      const { runs: [run] } = await runs.listRuns({ flowId }, caller)
      const output = await runs.getNodeData({ runId: run.id, nodeId: 'map', side: DataSide.OUTPUT }, caller)
      expect(JSON.parse(output.itemsJson)).toEqual(orders.map(({ id }, index) => ({ id, index })))
      const original = await runs.getNodeData({ runId: run.id, nodeId: 'web', side: DataSide.INPUT, sourcePort: 'event' }, caller)
      expect(JSON.parse(original.itemsJson)).toMatchObject([{ body: orders }])
      const { resultJson } = await flows.previewExpression({
        runId: run.id, nodeId: 'map', sample: { sourceNodeId: 'web', sourcePort: 'main', offset: 9 },
        expression: raw ? '{{ $("web").linked().id }}' : '{{ $("web").linked().body.id }}',
      }, caller)
      expect(resultJson).toBe('19')
      for (const [nodeId, sourcePort] of [['map', 'main'], ['web', 'input']]) {
        const preview = await flows.previewExpression({
          runId: run.id, nodeId, sample: { sourceNodeId: 'web', sourcePort, offset: 9 },
          expression: '{{ $itemIndex }} of {{ $input.length }}',
        }, caller)
        expect(JSON.parse(preview.resultJson)).toBe('9 of 10')
      }
    }
    const empty = await request.post(`${api}/webhook/default/${path}`, { data: [] })
    expect(empty.status()).toBe(200)
    expect(await empty.json()).toBeNull()
    const respond = await flows.listenForWebhook({
      flowId, nodeId: 'web', draft: {
        ...flow,
        nodes: [
          { ...flow.nodes[0], configJson: JSON.stringify({ path, useRawData: raw, responseMode: 'respond' }) },
          { ...flow.nodes[1], type: 'core.respond', configJson: '{"body":"{{ $input }}"}' },
        ],
      },
    }, caller)
    expect((await request.post(new URL(respond.path, api).href, { data: [] })).status()).toBe(502)
    if (raw) {
      // The selected row is local to the second edge. Its position on the
      // combined input port includes all ten items on the first edge.
      const { runId } = await runs.startRun({
        flowId, triggerNodeId: 'web', inputJson: JSON.stringify({ body: orders }),
        draft: {
          ...flow,
          nodes: [...flow.nodes, { ...flow.nodes[1], id: 'joined', configJson: JSON.stringify({
            keepOnlySet: true, assignments: [
              { name: 'id', value: '{{ $("web").linked().id }}' },
              { name: 'index', value: '{{ $itemIndex }}' },
              { name: 'count', value: '{{ $input.length }}' },
            ],
          }) }],
          edges: [...flow.edges, { ...flow.edges[0], to: 'joined' }, { ...flow.edges[0], from: 'map', to: 'joined' }],
        },
      }, caller)
      await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
      const joined = await runs.getNodeData({ runId, nodeId: 'joined', side: DataSide.OUTPUT }, caller)
      expect(JSON.parse(joined.itemsJson)[19]).toEqual({ id: 19, index: 19, count: 20 })
      const preview = await flows.previewExpression({
        runId, nodeId: 'joined', sample: { sourceNodeId: 'map', sourcePort: 'main', offset: 9 },
        expression: '{{ $("web").linked().id }} at {{ $itemIndex }} of {{ $input.length }}',
      }, caller)
      expect(JSON.parse(preview.resultJson)).toBe('19 at 19 of 20')

      const { secret } = await flows.rotateLegacyWebhookSecret({ flowId }, caller)
      const data = { id: 77, body: orders, headers: {}, query: {}, method: 'POST', path }
      const legacy = await request.post(`${api}/hooks/${flowId}`, { data, headers: { Authorization: `Bearer ${secret}` } })
      expect(legacy.status()).toBe(202)
      const { runs: [run] } = await runs.listRuns({ flowId }, caller)
      await expect.poll(async () => (await runs.getRun({ runId: run.id }, caller)).state?.run?.status).toBe('succeeded')
      const output = await runs.getNodeData({ runId: run.id, nodeId: 'web', side: DataSide.OUTPUT }, caller)
      expect(JSON.parse(output.itemsJson)).toEqual([data])
    }
    await page.goto(`/flows/${flowId}`)
    if (!raw) {
      await page.getByLabel('Email', { exact: true }).fill(account.email)
      await page.getByLabel('Password', { exact: true }).fill(account.password)
      await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    }
    await page.locator('.rm-node').filter({ hasText: 'Orders' }).locator('.node-tile').dblclick()
    const checkbox = page.getByRole('checkbox', { name: 'Use raw data' })
    await expect(checkbox).toBeChecked({ checked: raw })
    await checkbox.setChecked(!raw)
    await expect(checkbox).toBeChecked({ checked: !raw })
    await page.keyboard.press('Escape')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect.poll(async () => (await flows.getFlow({ id: flowId }, caller)).flow?.nodes[0].configJson)
      .toContain(`"useRawData":${!raw}`)
    await page.reload()
    await page.locator('.rm-node').filter({ hasText: 'Orders' }).locator('.node-tile').dblclick()
    await expect(checkbox).toBeChecked({ checked: !raw })
  }
})
