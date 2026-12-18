import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'

test('upgrade a v1 read, clear destructive predicates and save a routine without calling it', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED !== '1', 'Needs E2E_VERSIONED=1')
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const { credential } = await createClient(CredentialService, transport).createCredential({
    name: 'Offline routine', type: 'postgres',
    fields: { host: '127.0.0.1', port: '1', database: 'orders', username: 'fixture', password: 'fixture' },
  }, caller)
  const config = { credential: credential?.id, operation: 'select', namespace: 'public', relation: 'orders', filters: [{ column: 'id', operator: 'isNotNull' }] }
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Upgrade database node', nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'db', type: 'integration.postgres', x: 290, configJson: JSON.stringify(config) }], edges: [{ from: 'start', to: 'db' }],
  } }, caller)
  if (!flow) throw new Error('Missing flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const tile = page.locator('.rm-node').filter({ hasText: 'PostgreSQL' }).locator('.node-tile')
  await tile.dblclick()
  await page.getByText('Preview upgrade to v2').click()
  await page.getByRole('button', { name: 'Upgrade draft' }).click()
  await expect(page.getByText(/Behavior v2/)).toBeVisible()
  async function choose(label: string) {
    await page.locator('#db-operation').click()
    await page.getByRole('option', { name: label, exact: true }).click()
  }
  await choose('Delete Rows')
  await expect(page.getByText(/Delete all matching rows/)).toBeVisible()
  await expect(page.getByText('id', { exact: true })).toHaveCount(0)
  await choose('Call Procedure')
  await page.locator('#db-routineNamespace').fill('billing')
  await page.locator('#db-routine').fill('finalize_order')
  await page.getByText('Add argument').click()
  await page.getByLabel('Direction 1').selectOption('out')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await tile.dblclick()
  await expect(page.getByLabel('Direction 1')).toHaveValue('out')
  const saved = (await flows.getFlow({ id: flow.id }, caller)).flow?.nodes.find(n => n.id === 'db')
  expect(saved?.behaviorVersion).toBe(2)
  expect(JSON.parse(saved?.configJson ?? '{}')).not.toHaveProperty('filters')
})

for (const kind of ['postgres', 'mysql', 'mariadb']) {
  const port = process.env[`E2E_${kind.toUpperCase()}_PORT`]
  test(`persist both Record Exists branches on ${kind}`, async ({ baseURL }) => {
    test.skip(!port || process.env.E2E_VERSIONED !== '1', 'Needs disposable orders.sample_rows and E2E_VERSIONED=1')
    if (!baseURL || !port) throw new Error('Missing fixture URL')
    const transport = createTestTransport(baseURL)
    const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const flows = createClient(FlowService, transport)
    const runs = createClient(RunService, transport)
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: `${kind} routing`, type: kind === 'postgres' ? 'postgres' : 'mysql',
      fields: { host: '127.0.0.1', port, database: 'orders', username: 'fixture', password: 'fixture', tls: 'disable' },
    }, caller)
    const db = { type: `integration.${kind}`, behaviorVersion: 2 }
    const config = { credential: credential?.id, namespace: kind === 'postgres' ? 'public' : 'orders', relation: 'sample_rows' }
    const { flow } = await flows.saveFlow({ flow: {
      name: `Route ${kind}`, nodes: [
        { id: 'start', type: 'trigger.start', configJson: '{}' },
        { id: 'rows', ...db, configJson: JSON.stringify({ ...config, operation: 'query', sqlVersion: 1, sql: "SELECT 7 AS id, 'A' AS tag UNION ALL SELECT 9, 'B' UNION ALL SELECT 7, 'C' ORDER BY tag" }) },
        { id: 'probe', ...db, configJson: JSON.stringify({ ...config, operation: 'exists', filters: [{ column: 'label', operator: 'eq', value: '{{ $json.id }}' }] }) },
        ...['yes', 'no'].map(id => ({ id, type: 'core.noop', configJson: '{}' })),
      ], edges: [{ from: 'start', to: 'rows' }, { from: 'rows', to: 'probe' }, { from: 'probe', fromPort: 'true', to: 'yes' }, { from: 'probe', fromPort: 'false', to: 'no' }],
    } }, caller)
    if (!flow) throw new Error('Missing flow')
    const { runId } = await runs.startRun({ flowId: flow.id, draft: flow, inputJson: '{}' }, caller)
    const state = async () => (await runs.getRun({ runId }, caller)).state
    await expect.poll(async () => (await state())?.run?.status).toBe('succeeded')
    expect((await state())?.nodes.find(n => n.nodeId === 'probe')?.itemCounts).toEqual({ true: 2n, false: 1n })
    const output = async (nodeId: string) => JSON.parse((await runs.getNodeData({ runId, nodeId, side: DataSide.OUTPUT }, caller)).itemsJson)
    expect(await output('yes')).toEqual([{ id: 7, tag: 'A' }, { id: 7, tag: 'C' }])
    expect(await output('no')).toEqual([{ id: 9, tag: 'B' }])
  })
}
