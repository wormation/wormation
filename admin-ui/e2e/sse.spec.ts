import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { readFile } from 'node:fs/promises'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { DataPolicy, EventStreamStatus, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { serve } from './sse-fixture.mjs'
import { createTestTransport } from './transport'

test('start runs from an event stream and show its health', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const server = serve()
  try {
    const transport = createTestTransport(baseURL)
    const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
    const { token } = await createClient(AuthService, transport).login(account)
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const flows = createClient(FlowService, transport)
    const file = new URL('../../examples/node-smoke-tests/72-sse-trigger.json', import.meta.url)
    const bundle = JSON.parse(await readFile(file, 'utf8')) as { flows: { definition: { edges: { from: string, to: string }[], nodes: { id: string, name: string, type: string, config: object }[] } }[] }
    const definition = bundle.flows[0]?.definition
    if (!definition) throw new Error('Expected smoke flow 72')
    const { flow } = await flows.saveFlow({ flow: {
      name: 'Order events', settings: { dataPolicy: DataPolicy.FULL }, edges: definition.edges,
      nodes: definition.nodes.map((node, index) => ({
        id: node.id, name: node.name, type: node.type, x: index * 300, y: 0, configJson: JSON.stringify(node.config),
      })),
    } }, caller)
    if (!flow) throw new Error('Expected a flow')

    await page.goto(`/flows/${flow.id}`)
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const node = page.locator('.rm-node').filter({ hasText: 'Order events' }).locator('.node-tile')
    await node.dblclick()
    await expect(page.getByText('events sent in the meantime are lost', { exact: false })).toBeVisible()
    await page.getByRole('button', { name: 'Capture one event', exact: true }).click()
    await expect(page.getByRole('button', { name: /order.*1/ }).first()).toBeAttached()
    await page.locator('#stream-eventTypes').fill('created')
    await page.keyboard.press('Escape')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    expect(server.requests).toEqual([0])

    const versions = createClient(VersionService, transport)
    const draft = (await flows.getFlow({ id: flow.id }, caller)).flow
    await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: draft?.draftVersion }, caller)
    const published = (await flows.getFlow({ id: flow.id }, caller)).flow
    await versions.setFlowActive({ flowId: flow.id, expectedPublishedVersion: published?.publishedVersion, enabled: true }, caller)
    const registration = async () => (await flows.getFlowTriggers({ flowId: flow.id }, caller)).registrations[0]?.streamHealth
    await expect.poll(async () => (await registration())?.status, { timeout: 20_000 }).toBe(EventStreamStatus.CONNECTED)
    await expect.poll(async () => Number((await registration())?.reconnects ?? 0), { timeout: 30_000 }).toBeGreaterThan(0)
    const health = await registration()
    expect(health?.possibleGaps).toBe(0n)
    expect(health?.resumable).toBe(true)
    expect(server.requests.slice(0, 3)).toEqual([0, 0, 5])

    await page.reload()
    await node.dblclick()
    await expect(page.getByText('Published trigger health')).toBeVisible()
    await expect(page.getByText('Resumes after the last saved event', { exact: false })).toBeVisible()
    await page.screenshot({ path: '../target/browser-smoke/sse-trigger.png' })
  } finally {
    server.close()
  }
})
