import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { createTestTransport } from './transport'

// Use the disposable wormtest account from scripts/test-oracle.sh.
test('Oracle credential, MCP catalog, draft SQL and saved selection', async ({ page, baseURL }) => {
  const port = process.env.E2E_ORACLE_PORT
  test.skip(!port)
  if (!baseURL || !port) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const name = 'Node Smoke Tests · Oracle fixture'
  await page.goto('/credentials')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'New credential' }).first().click()
  const dialog = page.getByRole('dialog', { name: 'New credential' })
  await dialog.getByLabel('Name', { exact: true }).fill(name)
  await dialog.getByRole('combobox', { name: 'Type' }).click()
  await page.getByRole('option', { name: 'Oracle Database', exact: true }).click()
  await dialog.getByLabel('Host', { exact: true }).fill('127.0.0.1')
  await dialog.getByLabel('Port').fill(port)
  await dialog.getByLabel('Username').fill('wormtest')
  await dialog.getByLabel('Password', { exact: true }).fill('WormationTest366')
  await dialog.getByLabel('Service name').fill('FREEPDB1')
  await dialog.getByRole('combobox', { name: 'TLS mode' }).click()
  await expect(page.getByRole('option')).toHaveText([/Verify certificate and hostname/, 'Disable TLS (unencrypted)'])
  await page.getByRole('option', { name: 'Disable TLS (unencrypted)' }).click()
  await expect(dialog.getByText(/Statements and rows are readable/)).toBeVisible()
  await dialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(dialog.getByRole('status')).toContainText('Connection test passed')
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog).toHaveCount(0)
  const { credentials } = await createClient(CredentialService, transport).listCredentials({}, caller)
  const credential = credentials.find(entry => entry.name === name)
  if (!credential) throw new Error('Expected an Oracle credential')
  const issued = await auth.issueApiToken({ name: 'Oracle catalog', scopes: ['flows:write', 'credentials:read'] }, caller)
  async function catalog(tool: string, args: Record<string, string>) {
    const response = await page.request.post('/mcp', {
      headers: { Authorization: `Bearer ${issued.token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
      data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: tool, arguments: args } },
    })
    const body: unknown = await response.json()
    if (!body || typeof body !== 'object' || !('result' in body) || !body.result || typeof body.result !== 'object'
      || !('structuredContent' in body.result)) throw new Error('Missing catalog response')
    return body.result.structuredContent
  }
  const job = await catalog('begin_database_catalog', { credential_id: credential.id })
  if (!job || typeof job !== 'object' || !('id' in job) || typeof job.id !== 'string') throw new Error('Missing catalog job')
  const id = job.id
  await expect.poll(() => catalog('get_database_catalog', { id })).toMatchObject({ page: { names: expect.arrayContaining(['WORMTEST']) } })

  const sql = `CREATE OR REPLACE VIEW "order rows" AS SELECT 1 id, 'Zoë' name FROM dual`
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Oracle editor', settings: { dataPolicy: DataPolicy.FULL },
    nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'db', type: 'integration.oracle', name: 'Orders', x: 290, configJson: JSON.stringify({ credential: credential.id, operation: 'execute', sql }) },
    ],
    edges: [{ from: 'start', to: 'db' }],
  } }, caller)
  if (!flow) throw new Error('Expected a flow')
  const execute = async () => {
    const { runId } = await runs.startRun({ flowId: flow.id, inputJson: '{}' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    return (await runs.getNodeData({ runId, nodeId: 'db', side: DataSide.OUTPUT }, caller)).itemsJson
  }
  await execute()
  await page.goto(`/flows/${flow.id}`)
  const tile = page.locator('.rm-node').filter({ hasText: 'Orders' }).locator('.node-tile')
  await tile.dblclick()
  await expect(page.getByText(/requires database node v2|legacy SQL execution/)).toHaveCount(0)
  await page.locator('#db-operation').click()
  await page.getByRole('option', { name: 'Run SQL (return rows)', exact: true }).click()
  await page.getByRole('button', { name: 'Expand editor' }).click()
  const editor = page.getByRole('dialog', { name: 'Oracle SQL' })
  await expect(editor.getByText(/Positions start at :1/)).toBeVisible()
  const relation = editor.getByText('order rows', { exact: true })
  await expect(relation).toBeVisible()
  await editor.locator('.cm-content').click()
  await page.keyboard.press('ControlOrMeta+A')
  await page.keyboard.type('SELECT name FROM ')
  await relation.click()
  await editor.getByRole('button', { name: 'Insert', exact: true }).click()
  await expect(editor.locator('.cm-content')).toContainText('"WORMTEST"."order rows"')
  await editor.getByRole('button', { name: 'Execute', exact: true }).click()
  await expect(editor.getByText('Zoë').first()).toBeVisible()
  await editor.getByRole('button', { name: 'Apply to node' }).click()
  await page.locator('#db-operation').click()
  await page.getByRole('option', { name: 'Select Rows', exact: true }).click()
  const results = page.getByRole('list', { name: 'Catalog results' })
  await page.getByRole('button', { name: 'Browse schema', exact: true }).click()
  await results.getByRole('button', { name: 'WORMTEST', exact: true }).click()
  await page.getByRole('button', { name: 'Browse table or view', exact: true }).click()
  await results.getByRole('button', { name: 'order rows', exact: true }).click()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await tile.dblclick()
  await expect(page.locator('#db-database-relation')).toHaveValue('order rows')
  expect(JSON.parse(await execute())).toMatchObject([{ ID: 1, NAME: 'Zoë' }])
})
