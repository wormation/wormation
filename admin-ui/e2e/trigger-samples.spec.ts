import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'

test('capture and map one webhook request before explicitly loading the selected route', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the editor URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const login = await auth.login(account)
  const caller = { headers: { Authorization: `Bearer ${login.token}` } }
  const credentials = createClient(CredentialService, transport)
  const { credential } = await credentials.createCredential({
    name: 'Webhook capture fixture', type: 'webhookHeader', fields: { header: 'x-sample-key', value: 'sample-secret' },
  }, caller)
  if (!credential) throw new Error('Expected the Webhook credential')
  const { flow } = await flows.saveFlow({
    flow: {
      name: 'Trigger samples',
      nodes: [
        {
          id: 'web', name: 'Order webhook', type: 'trigger.webhook', x: 100, y: 120,
          configJson: JSON.stringify({ path: 'sample-orders', auth: 'credential', credential: credential.id }),
        },
        { id: 'start', name: 'Manual start', type: 'trigger.start', x: 100, y: 320 },
        { id: 'transform', type: 'core.set', x: 350, y: 220, configJson: '{"assignments":[{"name":"constant","value":"ok"}],"keepOnlySet":true}' },
        { id: 'target', name: 'Order details', type: 'core.set', x: 620, y: 220 },
        { id: 'later', type: 'core.set', x: 920, y: 220 },
      ],
      edges: [
        { from: 'web', to: 'transform' }, { from: 'start', to: 'transform' },
        { from: 'transform', to: 'target' }, { from: 'target', to: 'later' },
      ],
    },
  }, caller)
  if (!flow) throw new Error('Expected the saved flow')
  const flowId = flow.id
  await page.goto(`/flows/${flowId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('.rm-node').filter({ hasText: 'Order details' }).locator('.node-tile').dblclick()
  const source = page.getByRole('combobox', { name: 'Trigger to load input from' })
  await source.click()
  await page.getByRole('option', { name: /Order webhook/ }).click()
  const input = page.getByRole('region', { name: 'Trigger input' })
  await expect(input.getByRole('button', { name: /^body / })).toBeVisible()
  await expect(input.getByRole('button', { name: /^orderNumber / })).toHaveCount(0)
  await input.getByRole('button', { name: 'Capture one request' }).click()
  await expect(input.getByText('Waiting for one event…')).toBeVisible()
  const path = await input.locator('code').textContent()
  if (!path) throw new Error('Expected a capture URL')
  const url = new URL(path, baseURL)
  url.search = '?tag=first&tag=second'
  const headers = { 'x-sample-key': 'sample-secret', Cookie: 'sample=secret' }
  expect((await page.request.get(url.href)).status()).toBe(405)
  expect((await page.request.post(url.href, { data: { orderNumber: 41 } })).status()).toBe(401)
  expect((await page.request.post(url.href, {
    headers: { ...headers, 'Content-Type': 'application/json' }, data: Buffer.from('{'),
  })).status()).toBe(400)
  const deliveries = await Promise.all([
    page.request.post(url.href, { data: { orderNumber: 42 }, headers }),
    page.request.post(url.href, { data: { orderNumber: 42 }, headers }),
  ])
  expect(deliveries.map((response) => response.status()).sort()).toEqual([204, 404])
  await expect(input.getByRole('button', { name: /orderNumber.*42/ })).toBeVisible()
  await expect(input.getByRole('button', { name: /^cookie / })).toHaveCount(0)
  await expect(input.getByRole('button', { name: /^x-sample-key / })).toHaveCount(0)
  expect((await runs.listRuns({ flowId }, caller)).runs).toEqual([])

  await page.getByRole('button', { name: 'Load input', exact: true }).click()
  await expect(page.getByText('Not run', { exact: true })).toBeVisible()
  const { runs: [loaded] } = await runs.listRuns({ flowId }, caller)
  if (!loaded) throw new Error('Expected the explicit input load')
  const { state } = await runs.getRun({ runId: loaded.id }, caller)
  expect(state?.nodes.filter(({ status }) => status === 'succeeded').map(({ nodeId }) => nodeId).sort()).toEqual(['transform', 'web'])
  const event = await runs.getNodeData({ runId: loaded.id, nodeId: 'web', side: DataSide.INPUT }, caller)
  expect(JSON.parse(event.itemsJson)).toMatchObject([{
    method: 'POST', query: { tag: ['first', 'second'] }, body: { orderNumber: 42 },
  }])
  expect(event.itemsJson).not.toContain('sample-secret')
  expect(event.itemsJson).not.toContain('sample=secret')
  const delivered = await runs.getNodeData({ runId: loaded.id, nodeId: 'transform', side: DataSide.INPUT }, caller)
  expect(delivered.itemsJson).toBe(event.itemsJson)
  const inactive = await runs.getNodeData({ runId: loaded.id, nodeId: 'start', side: DataSide.INPUT }, caller)
  expect(inactive.itemsJson).toBe('[]')
  const { itemsJson } = await runs.getNodeData({ runId: loaded.id, nodeId: 'target', side: DataSide.INPUT }, caller)
  expect(JSON.parse(itemsJson)).toEqual([{ constant: 'ok' }])
  const { resultJson } = await flows.previewExpression({
    runId: loaded.id, nodeId: 'target', expression: '{{ $run.input.body.orderNumber }}',
  }, caller)
  expect(JSON.parse(resultJson)).toBe(42)

  await source.click()
  await page.getByRole('option', { name: /Manual start/ }).click()
  await expect(input.getByRole('button', { name: /orderNumber/ })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Test this node' })).toBeDisabled()
  await input.getByRole('button', { name: 'Paste example' }).click()
  await input.getByLabel('Example JSON').fill('[{"first":1},{"second":2}]')
  await expect(input.getByRole('button', { name: /second.*2/ })).toHaveAttribute('title', '$("start").linked().second')
  await input.getByRole('button', { name: 'Use example' }).click()
  await expect(input.getByText('Example values', { exact: false }).first()).toBeVisible()
  expect((await runs.listRuns({ flowId }, caller)).runs).toHaveLength(1)
})
