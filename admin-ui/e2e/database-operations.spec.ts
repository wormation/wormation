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
  await expect(page.getByText(/Row Exists requires database node v2/)).toBeVisible()
  await page.getByText('Preview upgrade to v3').click()
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(page.getByText(/Behavior v1/)).toBeVisible()
  await page.getByText('Preview upgrade to v3').click()
  await page.getByRole('button', { name: 'Upgrade draft' }).click()
  await expect(page.getByText(/Behavior v3/)).toBeVisible()
  async function choose(label: string) {
    await page.locator('#db-operation').click()
    await page.getByRole('option', { name: label, exact: true }).click()
  }
  await choose('Row Exists')
  await expect(page.getByText(/Route each original item/)).toBeVisible()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await tile.dblclick()
  await expect(page.locator('#db-operation')).toContainText('Row Exists')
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
  expect(saved?.behaviorVersion).toBe(3)
  expect(JSON.parse(saved?.configJson ?? '{}')).not.toHaveProperty('filters')
})

for (const [kind, label] of Object.entries({ postgres: 'PostgreSQL', mysql: 'MySQL', mariadb: 'MariaDB' })) {
  test(`discover Row Exists before configuring ${label}`, async ({ page }) => {
    await page.goto('/')
    await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
    await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.getByRole('button', { name: 'New flow', exact: true }).click()
    await page.getByRole('button', { name: 'Add a node after Start', exact: true }).click()
    await page.getByRole('combobox', { name: 'Search nodes' }).fill(label)
    await page.getByRole('option').filter({ has: page.getByText(label, { exact: true }) }).click()
    await page.getByRole('button', { name: 'Fit View', exact: true }).click()
    await page.locator('.rm-node').filter({ hasText: label }).locator('.node-tile').dblclick()
    const legacy = process.env.E2E_VERSIONED === '0'
    if (legacy) await expect(page.getByText(/only legacy operations/)).toBeVisible()
    else await expect(page.getByText(/Behavior v3/)).toBeVisible()
    await page.locator('[id$="-operation"]').click()
    await expect(page.getByRole('option', { name: 'Select Rows', exact: true })).toBeVisible()
    const exists = page.getByRole('option', { name: 'Row Exists', exact: true })
    await expect(exists).toHaveCount(legacy ? 0 : 1)
    if (!legacy) {
      await exists.click()
      await expect(page.getByText(/Route each original item/)).toBeVisible()
    }
  })

  const port = process.env[`E2E_${kind.toUpperCase()}_PORT`]
  test(`persist both Row Exists branches on ${kind}`, async ({ baseURL, page }) => {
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
        { id: 'rows', type: db.type, name: 'Source rows', x: 290, configJson: JSON.stringify({ ...config, operation: 'query', sqlVersion: 1, sql: "SELECT 7 AS id, 'A' AS tag UNION ALL SELECT 9, 'B' UNION ALL SELECT 7, 'C' ORDER BY tag" }) },
        { id: 'probe', ...db, x: 580, configJson: JSON.stringify({ ...config, operation: 'exists', filters: [{ column: 'label', operator: 'eq', value: '{{ $json.id }}' }] }) },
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

    await page.goto(`/flows/${flow.id}`)
    await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
    await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.locator('.rm-node').filter({ hasText: 'Source rows' }).locator('.node-tile').dblclick()
    await expect(page.getByText(/Row Exists requires database node v2/)).toBeVisible()
    await page.getByText('Preview upgrade to v3').click()
    await page.getByRole('button', { name: 'Upgrade draft' }).click()
    const operation = page.locator('#rows-operation')
    await operation.click()
    await page.getByRole('option', { name: 'Row Exists', exact: true }).click()
    await expect(page.getByText(/main → probe/)).toBeVisible()
    await page.getByRole('button', { name: 'Cancel', exact: true }).click()
    await expect(operation).toContainText('Run SQL')
  })

  test(`insert only new rows in a loop on ${kind}`, async ({ baseURL }) => {
    test.skip(!port || process.env.E2E_VERSIONED !== '1', 'Needs disposable orders.sample_rows and E2E_VERSIONED=1')
    if (!baseURL || !port) throw new Error('Missing fixture URL')
    const transport = createTestTransport(baseURL)
    const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const flows = createClient(FlowService, transport)
    const runs = createClient(RunService, transport)
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: `${kind} import`, type: kind === 'postgres' ? 'postgres' : 'mysql',
      fields: { host: '127.0.0.1', port, database: 'orders', username: 'fixture', password: 'fixture', tls: 'disable' },
    }, caller)
    const type = `integration.${kind}`
    const config = { credential: credential?.id, namespace: kind === 'postgres' ? 'public' : 'orders', relation: 'sample_rows' }
    const { flow } = await flows.saveFlow({ flow: {
      name: `Import ${kind}`, nodes: [
        { id: 'start', type: 'trigger.start', configJson: '{}' },
        { id: 'each', type: 'core.loop', behaviorVersion: 2, configJson: '{"mode":"forEach","batchSize":1}' },
        { id: 'new', type, behaviorVersion: 3, configJson: JSON.stringify({ ...config, operation: 'exists', existsOutput: 'filter',
          passWhen: 'notExists', filters: [{ column: 'label', operator: 'eq', value: '{{ $json.id }}' }] }) },
        { id: 'insert', type, behaviorVersion: 3, configJson: JSON.stringify({ ...config, operation: 'insert',
          writeFields: [{ column: 'label', expression: '{{ $json.id }}' }] }) },
      ], edges: [{ from: 'start', to: 'each' }, { from: 'each', fromPort: 'body', to: 'new' }, { from: 'new', to: 'insert' }],
    } }, caller)
    if (!flow) throw new Error('Missing flow')
    const id = `new-${Date.now()}`
    for (const inserted of [1, 0]) {
      // The second item repeats the first, so its iteration has nothing to insert.
      const { runId } = await runs.startRun({ flowId: flow.id, draft: flow, inputJson: JSON.stringify([{ id }, { id }]) }, caller)
      await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
      const { itemsJson } = await runs.getNodeData({ runId, nodeId: 'each', side: DataSide.OUTPUT }, caller)
      expect(JSON.parse(itemsJson || '[]')).toHaveLength(inserted)
    }
  })
}
