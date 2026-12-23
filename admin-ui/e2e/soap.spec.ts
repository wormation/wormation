import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { readFile } from 'node:fs/promises'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { port, serve } from './soap-fixture.mjs'
import { createTestTransport } from './transport'

test('call a SOAP service with XML, values and WS-Security', async ({ page, baseURL }) => {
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
      name: 'Node Smoke Tests · SOAP fixture', type: 'httpBasic',
      fields: { origin: `http://127.0.0.1:${port}`, username: 'fixture', password: 'fixture-password' },
    }, caller)
    if (!credential) throw new Error('Expected a credential')
    const file = new URL('../../examples/node-smoke-tests/71-soap-request.json', import.meta.url)
    const bundle = JSON.parse(await readFile(file, 'utf8')) as { flows: { definition: { edges: { from: string, to: string }[], nodes: { id: string, name: string, type: string, config: object }[] } }[] }
    const definition = bundle.flows[0]?.definition
    if (!definition) throw new Error('Expected smoke flow 71')
    const bound = JSON.parse(JSON.stringify(definition.nodes).replaceAll('rustmation:credential:0', credential.id)) as typeof definition.nodes
    const { flow } = await flows.saveFlow({ flow: {
      name: 'SOAP orders', settings: { dataPolicy: DataPolicy.FULL }, edges: definition.edges,
      nodes: bound.map((node, index) => ({
        id: node.id, name: node.name, type: node.type, x: index * 300, y: 0, configJson: JSON.stringify(node.config),
      })),
    } }, caller)
    if (!flow) throw new Error('Expected a flow')
    const execute = async (input: object) => {
      const { runId } = await runs.startRun({ flowId: flow.id, inputJson: JSON.stringify(input) }, caller)
      const run = async () => (await runs.getRun({ runId }, caller)).state?.run
      await expect.poll(async () => (await run())?.status).toMatch(/succeeded|failed/)
      const output = await runs.getNodeData({ runId, nodeId: 'confirm', side: DataSide.OUTPUT }, caller)
      return { error: (await run())?.error, output: JSON.parse(output.itemsJson) as unknown }
    }
    const confirmed = (id: string) => [{ 'o:Order': { 'xmlns:o': 'urn:orders', 'o:id': id, 'o:status': 'confirmed' } }]
    expect(await execute({})).toEqual({ error: '', output: confirmed('7') })

    await page.goto(`/flows/${flow.id}`)
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const node = page.locator('.rm-node').filter({ hasText: 'Get order 7' }).locator('.node-tile')
    await node.dblclick()
    await expect(page.getByText('In XML, wrap values in escapeHtml().', { exact: false })).toBeVisible()
    await page.locator('#order-body').click()
    await page.keyboard.press('ControlOrMeta+a')
    await page.keyboard.insertText('<o:GetOrder xmlns:o="urn:orders"><o:id>{{ escapeHtml($json.id) }}</o:id></o:GetOrder>')
    await page.screenshot({ path: '../target/browser-smoke/soap-node.png' })
    await page.keyboard.press('Escape')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    await page.reload()
    await node.dblclick()
    await expect(page.locator('#order-body')).toContainText('escapeHtml($json.id)')

    expect(await execute({ id: 'Zoë & <7>' })).toEqual({ error: '', output: confirmed('Zoë & <7>') })
    const failed = await execute({ id: 'missing' })
    expect(failed.error).toContain('SOAP fault s:Client: no such order')
    expect(JSON.stringify(await flows.getFlow({ id: flow.id }, caller), (_, value: unknown) => typeof value === 'bigint' ? String(value) : value)).not.toContain('fixture-password')
  } finally {
    server.close()
  }
})
