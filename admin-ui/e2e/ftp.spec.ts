import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { readFile } from 'node:fs/promises'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { createTestTransport } from './transport'

// Needs the disposable FTP server of smoke flow 69 with an empty folder.
test('exchange files over FTP and pick a remote file', async ({ page, baseURL }) => {
  const port = process.env.E2E_FTP_PORT
  test.skip(!port)
  if (!baseURL || !port) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const name = 'Node Smoke Tests · FTP fixture'

  await page.goto('/credentials')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'New credential' }).first().click()
  const dialog = page.getByRole('dialog', { name: 'New credential' })
  await dialog.getByLabel('Name', { exact: true }).fill(name)
  await dialog.getByRole('combobox', { name: 'Type' }).click()
  await page.getByRole('option', { name: 'FTP / FTPS', exact: true }).click()
  await dialog.getByLabel('Host', { exact: true }).fill('127.0.0.1')
  await dialog.getByLabel('Port').fill(port)
  await dialog.getByLabel('Username').fill('fixture')
  await dialog.getByLabel('Password', { exact: true }).fill('fixture-password')
  await expect(dialog.getByRole('combobox', { name: 'Security' })).toContainText('Explicit TLS (default)')
  await dialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(dialog.getByText('no password was sent', { exact: false })).toBeVisible()
  await dialog.getByRole('combobox', { name: 'Security' }).click()
  await page.getByRole('option', { name: 'None (unencrypted)' }).click()
  await expect(dialog.getByText('The password and files can be read in transit.', { exact: false })).toBeVisible()
  await dialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(dialog.getByRole('status')).toContainText('Connection test passed')
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog).toHaveCount(0)
  const { credentials } = await createClient(CredentialService, transport).listCredentials({}, caller)
  const credential = credentials.find(entry => entry.name === name)
  if (!credential) throw new Error('Expected an FTP credential')

  const file = new URL('../../examples/node-smoke-tests/69-ftp.json', import.meta.url)
  const bundle = JSON.parse(await readFile(file, 'utf8')) as { flows: { definition: { edges: { from: string, to: string }[], nodes: { id: string, name: string, type: string, config: object }[] } }[] }
  const definition = bundle.flows[0]?.definition
  if (!definition) throw new Error('Expected smoke flow 69')
  const bound = JSON.parse(JSON.stringify(definition.nodes).replaceAll('rustmation:credential:0', credential.id)) as typeof definition.nodes
  const save = (label: string, nodes: typeof bound, edges: typeof definition.edges) => flows.saveFlow({ flow: {
    name: label, settings: { dataPolicy: DataPolicy.FULL }, edges,
    nodes: nodes.map((node, index) => ({
      id: node.id, name: node.name, type: node.type, x: index * 300, y: 0, configJson: JSON.stringify(node.config),
    })),
  } }, caller)
  const run = async (flowId: string) => {
    const { runId } = await runs.startRun({ flowId, inputJson: '{}' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toMatch(/succeeded|failed/)
    expect((await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    return runId
  }
  const { flow } = await save('FTP exchange', bound, definition.edges)
  if (!flow) throw new Error('Expected a flow')
  const runId = await run(flow.id)
  const output = async (nodeId: string) => JSON.parse((await runs.getNodeData({ runId, nodeId, side: DataSide.OUTPUT }, caller)).itemsJson) as unknown
  expect(await output('read')).toEqual([{ sku: 'PEN', qty: '2' }])
  expect(await output('list')).toMatchObject([{ path: '/node-smoke-test.csv', name: 'node-smoke-test.csv', type: 'file' }])
  expect(await output('delete')).toEqual([{ path: '/node-smoke-test.csv.done', deleted: true }])

  // Leave a file to pick, then save and reopen the node.
  const chain = ['start', 'rows', 'file', 'upload']
  const { flow: upload } = await save('FTP picker', bound.filter(node => chain.includes(node.id)), definition.edges.filter(edge => chain.includes(edge.to)))
  if (!upload) throw new Error('Expected a flow')
  await run(upload.id)
  await page.goto(`/flows/${upload.id}`)
  const node = page.locator('.rm-node').filter({ hasText: 'Upload the file' }).locator('.node-tile')
  await node.dblclick()
  await page.getByRole('combobox', { name: 'Operation' }).click()
  await page.getByRole('option', { name: 'Rename or move' }).click()
  await expect(page.getByText('The server decides whether an existing file is replaced.', { exact: false })).toBeVisible()
  await page.getByRole('button', { name: /Browse/ }).first().click()
  await page.getByText('node-smoke-test.csv', { exact: true }).click()
  await page.getByRole('button', { name: 'Use this file' }).click()
  await page.getByRole('textbox', { name: 'New path' }).fill('/archive.csv')
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node.dblclick()
  await expect(page.getByRole('textbox', { name: 'New path' })).toHaveValue('/archive.csv')
  const saved = (await flows.getFlow({ id: upload.id }, caller)).flow
  expect(JSON.parse(saved?.nodes.find(entry => entry.id === 'upload')?.configJson ?? '{}')).toMatchObject({
    operation: 'rename', path: '/node-smoke-test.csv', newPath: '/archive.csv',
  })
})
