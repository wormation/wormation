import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { readFile } from 'node:fs/promises'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { createTestTransport } from './transport'

// Needs SQL Server with user `sa`, password `Wormation-test1` and an empty database `wormation_test`.
test('browse, query and route rows from SQL Server', async ({ page, baseURL }) => {
  const port = process.env.E2E_MSSQL_PORT
  test.skip(!port)
  if (!baseURL || !port) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const name = 'Node Smoke Tests · SQL Server fixture'

  await page.goto('/credentials')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'New credential' }).first().click()
  const dialog = page.getByRole('dialog', { name: 'New credential' })
  await dialog.getByLabel('Name', { exact: true }).fill(name)
  await dialog.getByRole('combobox', { name: 'Type' }).click()
  await page.getByRole('option', { name: 'Microsoft SQL Server', exact: true }).click()
  await dialog.getByLabel('Host', { exact: true }).fill('127.0.0.1')
  await dialog.getByLabel('Port').fill(port)
  await dialog.getByLabel('Username').fill('sa')
  await dialog.getByLabel('Password', { exact: true }).fill('Wormation-test1')
  await dialog.getByLabel('Database').fill('wormation_test')
  await dialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(dialog.getByText(/certificate/).last()).toBeVisible()
  await dialog.getByRole('combobox', { name: 'TLS mode' }).click()
  await expect(page.getByRole('option')).toHaveText([/Verify certificate and hostname/, 'Encrypt without verification'])
  await page.getByRole('option', { name: 'Encrypt without verification' }).click()
  await dialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(dialog.getByRole('status')).toContainText('Connection test passed')
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog).toHaveCount(0)
  const { credentials } = await createClient(CredentialService, transport).listCredentials({}, caller)
  const credential = credentials.find(entry => entry.name === name)
  if (!credential) throw new Error('Expected a SQL Server credential')

  async function run(flowId: string, nodeId: string) {
    const { runId } = await runs.startRun({ flowId, inputJson: '{}' }, caller)
    const state = async () => (await runs.getRun({ runId }, caller)).state
    await expect.poll(async () => (await state())?.run?.status).toBe('succeeded')
    const { itemsJson } = await runs.getNodeData({ runId, nodeId, side: DataSide.OUTPUT }, caller)
    return JSON.parse(itemsJson) as unknown
  }

  // The smoke flow, as users import it.
  const file = new URL('../../examples/node-smoke-tests/73-sql-server.json', import.meta.url)
  const bundle = JSON.parse(await readFile(file, 'utf8')) as { flows: { definition: {
    nodes: { id: string, name?: string, type: string, config: object }[]; edges: { from: string, to: string, from_port?: string }[]
  } }[] }
  const definition = bundle.flows[0]?.definition
  if (!definition) throw new Error('Expected a smoke flow')
  const { flow: smoke } = await flows.saveFlow({ flow: {
    name: 'SQL Server smoke', settings: { dataPolicy: DataPolicy.FULL },
    nodes: definition.nodes.filter(node => node.id !== 'guide').map((node, index) => ({
      id: node.id, name: node.name, type: node.type, x: index * 300,
      configJson: JSON.stringify(node.config).replaceAll('rustmation:credential:0', credential.id),
    })),
    edges: definition.edges.map(edge => ({ from: edge.from, to: edge.to, fromPort: edge.from_port })),
  } }, caller)
  if (!smoke) throw new Error('Expected a flow')
  expect(await run(smoke.id, 'known')).toMatchObject([{ schema_name: 'dbo' }])
  expect(await run(smoke.id, 'missing')).toMatchObject([{ schema_name: '' }])

  const setup = `CREATE TABLE dbo.[order rows] (id int PRIMARY KEY, name nvarchar(50));
    INSERT INTO dbo.[order rows] VALUES (1, N'Zoë'), (2, N'Ada'), (3, N'Bob')`
  const { flow } = await flows.saveFlow({ flow: {
    name: 'SQL Server editor', settings: { dataPolicy: DataPolicy.FULL },
    nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'db', type: 'integration.mssql', name: 'Orders', x: 290, configJson: JSON.stringify({ credential: credential.id, operation: 'execute', sql: setup }) },
    ],
    edges: [{ from: 'start', to: 'db' }],
  } }, caller)
  if (!flow) throw new Error('Expected a flow')
  await run(flow.id, 'db')

  await page.goto(`/flows/${flow.id}`)
  const tile = page.locator('.rm-node').filter({ hasText: 'Orders' }).locator('.node-tile')
  await tile.dblclick()
  await expect(page.getByText(/requires database node v2|legacy SQL execution/)).toHaveCount(0)
  // Edit and execute SQL with a name from the schema browser.
  await page.locator('#db-operation').click()
  await page.getByRole('option', { name: 'Run SQL (return rows)', exact: true }).click()
  await page.getByRole('button', { name: 'Expand editor' }).click()
  const editor = page.getByRole('dialog', { name: 'SQL Server query' })
  await expect(editor.getByText('Positions start at @P1.')).toBeVisible()
  const relation = editor.getByRole('treeitem').filter({ hasText: 'order rows' }).last()
  await expect(relation).toBeVisible()
  await editor.locator('.cm-content').click()
  await page.keyboard.press('ControlOrMeta+A')
  await page.keyboard.type('SELECT name FROM ')
  await relation.click()
  await editor.getByRole('button', { name: 'Insert', exact: true }).click()
  await expect(editor.locator('.cm-content')).toContainText('[dbo].[order rows]')
  await editor.getByRole('button', { name: 'Execute', exact: true }).click()
  await expect(editor.getByText('Zoë').first()).toBeVisible()
  await editor.getByRole('button', { name: 'Apply to node' }).click()

  // Build a query with the pickers, then save, reopen and run it.
  await page.locator('#db-operation').click()
  await page.getByRole('option', { name: 'Select Rows', exact: true }).click()
  const results = page.getByRole('list', { name: 'Catalog results' })
  await page.getByRole('button', { name: 'Browse schema', exact: true }).click()
  await results.getByRole('button', { name: 'dbo', exact: true }).click()
  await page.getByRole('button', { name: 'Browse table or view', exact: true }).click()
  await results.getByRole('button', { name: 'order rows', exact: true }).click()
  await page.getByRole('switch', { name: 'Paginate results' }).click()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await tile.dblclick()
  await expect(page.locator('#db-operation')).toContainText('Select Rows')
  await expect(page.locator('#db-database-relation')).toHaveValue('order rows')
  const saved = (await flows.getFlow({ id: flow.id }, caller)).flow?.nodes.find(node => node.id === 'db')
  expect(JSON.parse(saved?.configJson ?? '{}')).toMatchObject({ operation: 'select', namespace: 'dbo', relation: 'order rows', pagination: true })
  expect(await run(flow.id, 'db')).toMatchObject([{ id: 1, name: 'Zoë' }, { id: 2, name: 'Ada' }, { id: 3, name: 'Bob' }])
})
