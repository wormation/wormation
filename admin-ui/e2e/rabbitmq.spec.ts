import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { readFile } from 'node:fs/promises'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

// Needs RabbitMQ with guest/guest and the queue `wormation-node-fixture`; see smoke flow 68.
test('publish to a queue, sample it and start runs from it', async ({ page, baseURL }) => {
  const port = process.env.E2E_AMQP_PORT
  test.skip(!port)
  if (!baseURL || !port) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const name = 'Node Smoke Tests · RabbitMQ fixture'

  await page.goto('/credentials')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'New credential' }).first().click()
  const dialog = page.getByRole('dialog', { name: 'New credential' })
  await dialog.getByLabel('Name', { exact: true }).fill(name)
  await dialog.getByRole('combobox', { name: 'Type' }).click()
  await page.getByRole('option', { name: 'RabbitMQ (AMQP 0.9.1)', exact: true }).click()
  await dialog.getByLabel('Host', { exact: true }).fill('127.0.0.1')
  await dialog.getByLabel('Port').fill(port)
  await dialog.getByLabel('Username').fill('guest')
  await dialog.getByLabel('Password', { exact: true }).fill('guest')
  await expect(dialog.getByText('The default port is 5671 with TLS and 5672 without.')).toBeVisible()
  await dialog.getByRole('combobox', { name: 'TLS mode' }).click()
  await page.getByRole('option', { name: 'Disable TLS (unencrypted)' }).click()
  await dialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(dialog.getByRole('status')).toContainText('Connection test passed')
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog).toHaveCount(0)
  const { credentials } = await createClient(CredentialService, transport).listCredentials({}, caller)
  const credential = credentials.find(entry => entry.name === name)
  if (!credential) throw new Error('Expected a RabbitMQ credential')

  const file = new URL('../../examples/node-smoke-tests/68-rabbitmq.json', import.meta.url)
  const bundle = JSON.parse(await readFile(file, 'utf8')) as { flows: { definition: { nodes: { id: string, name: string, type: string, config: object }[] } }[] }
  const bound = JSON.parse(JSON.stringify(bundle.flows[0]?.definition.nodes).replaceAll('rustmation:credential:0', credential.id)) as { id: string, name: string, type: string, config: object }[]
  const { flow } = await flows.saveFlow({ flow: {
    name: 'RabbitMQ round trip', settings: { dataPolicy: DataPolicy.FULL },
    nodes: bound.map((node, index) => ({
      id: node.id, name: node.name, type: node.type, x: index * 300, y: node.id === 'queue' ? 200 : 0,
      configJson: JSON.stringify(node.config),
    })),
    edges: [{ from: 'start', to: 'publish' }],
  } }, caller)
  if (!flow) throw new Error('Expected a flow')
  // The form must read and write the headers that the node sends.
  await page.goto(`/flows/${flow.id}`)
  await page.locator('.rm-node').filter({ hasText: 'Publish one synthetic message' }).last().locator('.node-tile').dblclick()
  await expect(page.getByLabel('Value 1')).toHaveValue('node-smoke-test')
  await page.getByRole('button', { name: 'Add Headers' }).click()
  await page.getByLabel('Name 2').fill('added')
  await page.getByLabel('Value 2').fill('in the form')
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  const { runId } = await runs.startRun({ flowId: flow.id, inputJson: '{}' }, caller)
  await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')

  await page.goto(`/flows/${flow.id}`)
  await page.locator('.rm-node').filter({ hasText: 'Start from the queue' }).locator('.node-tile').dblclick()
  await page.getByRole('button', { name: 'Fetch one message' }).click()
  await expect(page.getByRole('button', { name: /^payload\.?.*fixture.*node-smoke-test|^fixture .*node-smoke-test/ })).toBeAttached()
  await expect(page.getByText('It is then marked as redelivered', { exact: false }).last()).toBeVisible()
  await expect(page.getByText('Stop leaves the message in the queue', { exact: false })).toBeVisible()
  await page.getByRole('combobox', { name: 'Oversized messages' }).click()
  await page.getByRole('option', { name: 'Reject' }).click()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  const saved = (await flows.getFlow({ id: flow.id }, caller)).flow
  expect(JSON.parse(saved?.nodes.find(node => node.id === 'queue')?.configJson ?? '{}')).toMatchObject({
    queue: 'wormation-node-fixture', oversized: 'reject',
  })

  const versions = createClient(VersionService, transport)
  await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: saved?.draftVersion }, caller)
  const published = (await flows.getFlow({ id: flow.id }, caller)).flow
  await versions.setFlowActive({ flowId: flow.id, expectedPublishedVersion: published?.publishedVersion, enabled: true }, caller)
  const started = async () => (await runs.listRuns({ flowId: flow.id }, caller)).runs.find(run => run.trigger === 'rabbitmq')
  await expect.poll(async () => (await started())?.status, { timeout: 25_000 }).toBe('succeeded')
  const event = await runs.getNodeData({ runId: (await started())?.id, nodeId: 'queue', side: DataSide.OUTPUT }, caller)
  expect(JSON.parse(event.itemsJson)).toMatchObject([{
    queue: 'wormation-node-fixture', exchange: '', redelivered: true,
    headers: { source: 'node-smoke-test', added: 'in the form' }, payload: { fixture: 'node-smoke-test' },
  }])
  await page.reload()
  await page.locator('.rm-node').filter({ hasText: 'Start from the queue' }).locator('.node-tile').dblclick()
  await expect(page.getByText('Published trigger health')).toBeVisible()
  await expect(page.getByText(/^Succeeded/).first()).toBeVisible()
  await versions.setFlowActive({ flowId: flow.id, expectedPublishedVersion: published?.publishedVersion, enabled: false }, caller)
})
