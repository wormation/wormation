import { createClient } from '@connectrpc/connect'
import { expect, type Page, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { type Flow, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { SharedKvService } from '../src/gen/wormation/v1/kv_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { InternalColumnKind as Kind } from '../src/gen/wormation/v1/table_pb'
import { tableFixture } from './tables'
import { createTestTransport } from './transport'

test.skip(process.env.E2E_VERSIONED === '0', 'Requires node behavior versions')

const start = { id: 'start', type: 'trigger.start', configJson: '{}' }

function config(flow: Flow | undefined, id: string) {
  const parsed: Record<string, unknown> = JSON.parse(flow?.nodes.find(node => node.id === id)?.configJson ?? '{}')
  return parsed
}

/** The table fixture signs in without waiting, so navigating at once would lose the session. */
async function openFlow(page: Page, id: string | undefined) {
  await expect(page.getByLabel('Password', { exact: true })).toHaveCount(0)
  await page.goto(`/flows/${id}`)
}

async function openNode(page: Page, name: string) {
  await page.locator('.rm-node').filter({ hasText: name }).locator('.node-tile').last().dblclick()
}

async function choose(page: Page, field: string, option: string) {
  await page.locator(field).click()
  await page.getByRole('option', { name: option, exact: true }).click()
}

test('Key Exists protects branch connections and filters missing keys in a loop', async ({ page, baseURL }) => {
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  await createClient(SharedKvService, transport).setKey({ key: 'seen:A', valueJson: 'null' }, auth)
  const kv = { type: 'core.kvStore', behaviorVersion: 1, x: 310 }
  const key = 'seen:{{ $json.id }}'
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Check imported keys', nodes: [start,
      { ...kv, id: 'check', name: 'Seen before', configJson: JSON.stringify({ operation: 'exists', key }) },
      { id: 'seen', type: 'core.noop', x: 560, configJson: '{}' },
      { id: 'each', type: 'core.loop', behaviorVersion: 2, x: 260, y: 300, configJson: '{"mode":"forEach","batchSize":1}' },
      { ...kv, id: 'inner', name: 'New orders', y: 366, configJson: JSON.stringify({ operation: 'get', key }) },
    ],
    edges: [{ from: 'start', to: 'check' }, { from: 'check', fromPort: 'true', to: 'seen' },
      { from: 'start', to: 'each' }, { from: 'each', fromPort: 'body', to: 'inner' }],
  } }, auth)
  if (!flow) throw Error('Missing flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await openNode(page, 'Seen before')
  await expect(page.locator('#check-resultField')).toHaveCount(0)
  await expect(page.locator('#check-existsOutput')).toContainText('True and false')
  await choose(page, '#check-existsOutput', 'Filter')
  const dialog = page.getByRole('alertdialog')
  await expect(dialog).toContainText('true → seen')
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.locator('#check-existsOutput')).toContainText('True and false')
  await openNode(page, 'New orders')
  await choose(page, '#inner-operation', 'Key Exists')
  await expect(page.locator('#inner-existsOutput')).toContainText('Filter')
  await choose(page, '#inner-passWhen', 'Key does not exist')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  const { flow: draft } = await flows.getFlow({ id: flow.id }, auth)
  expect(config(draft, 'inner')).toMatchObject({ operation: 'exists', existsOutput: 'filter', passWhen: 'notExists' })
  const { runId } = await runs.startRun({ flowId: flow.id, draft, inputJson: '[{"id":"A"},{"id":"B","kv":7}]' }, auth)
  await expect.poll(async () => (await runs.getRun({ runId }, auth)).state?.run?.status).toBe('succeeded')
  const { itemsJson } = await runs.getNodeData({ runId, nodeId: 'each', side: DataSide.OUTPUT }, auth)
  expect(JSON.parse(itemsJson)).toEqual([{ id: 'B', kv: 7 }])
})

test('filter orders by Row Exists inside a loop', async ({ page, baseURL }) => {
  const table = await tableFixture(page, baseURL, 'Imported orders', [['Order', Kind.TEXT]], [{ Order: 'A' }])
  const transport = createTestTransport(baseURL ?? '')
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const filters = [{ column: table.id('Order'), operator: 'equal', value: '{{ $json.id }}' }]
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Import new orders', nodes: [start,
      { id: 'each', type: 'core.loop', behaviorVersion: 2, x: 260, configJson: '{"mode":"forEach","batchSize":1}' },
      { id: 'check', name: 'Not imported yet', type: 'core.internal_table', behaviorVersion: 4, x: 310, y: 66,
        configJson: JSON.stringify({ operation: 'list', tableId: table.tableId, filters }) },
      { id: 'next', name: 'Import order', type: 'core.noop', x: 492, y: 66, configJson: '{}' },
    ],
    edges: [{ from: 'start', to: 'each' }, { from: 'each', fromPort: 'body', to: 'check' }, { from: 'check', to: 'next' }],
  } }, table.auth)
  if (!flow) throw Error('Missing flow')
  const saved = async () => (await flows.getFlow({ id: flow.id }, table.auth)).flow
  const save = async () => {
    await table.button('Save draft*').click()
    await expect(table.button('Save draft')).toBeVisible()
  }

  await openFlow(page, flow.id)
  await openNode(page, 'Not imported yet')
  await page.getByRole('combobox', { name: 'Internal table operation' }).click()
  await page.getByRole('option', { name: 'Row Exists', exact: true }).click()
  await expect(page.locator('#check-exists-output')).toContainText('Filter')
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  await expect(page.locator('.vue-flow__edge')).toHaveCount(3)
  await expect(page.locator('#check-pass-when')).toContainText('A row exists')
  await choose(page, '#check-pass-when', 'No row exists')
  await expect(page.getByText(/continues unchanged on main if no row matches/)).toBeVisible()

  await page.getByRole('tab', { name: 'Settings' }).click()
  const warning = page.getByText('If the check fails, all items pass the filter.')
  await expect(warning).toHaveCount(0)
  await choose(page, '#node-on-error', 'Continue on the main output')
  await expect(warning).toBeVisible()
  await choose(page, '#node-on-error', 'Stop the run')
  await expect(warning).toHaveCount(0)
  await save()
  expect(config(await saved(), 'check')).toMatchObject({ operation: 'exists', existsOutput: 'filter', passWhen: 'notExists', filters })
  expect((await saved())?.edges).toHaveLength(3)
  await page.reload()
  await openNode(page, 'Not imported yet')
  await expect(page.locator('#check-pass-when')).toContainText('No row exists')

  const { runId } = await runs.startRun({ flowId: flow.id, draft: await saved(), inputJson: '[{"id":"A"},{"id":"B"}]' }, table.auth)
  await expect.poll(async () => (await runs.getRun({ runId }, table.auth)).state?.run?.status).toBe('succeeded')
  const { itemsJson } = await runs.getNodeData({ runId, nodeId: 'each', side: DataSide.OUTPUT }, table.auth)
  expect(JSON.parse(itemsJson)).toEqual([{ id: 'B' }])
})

for (const [kind, version] of Object.entries({ postgres: 3, mysql: 3, mariadb: 3, mssql: 2 })) {
  test(`switch the Row Exists output on ${kind}`, async ({ page, baseURL }) => {
    const transport = createTestTransport(baseURL ?? '')
    const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
    const { token } = await createClient(AuthService, transport).login(account)
    const auth = { headers: { Authorization: `Bearer ${token}` } }
    const flows = createClient(FlowService, transport)
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: `Offline ${kind}`, type: kind === 'mariadb' ? 'mysql' : kind,
      fields: { host: '127.0.0.1', port: '1', database: 'orders', username: 'fixture', password: 'fixture' },
    }, auth)
    const base = { credential: credential?.id, namespace: 'public', relation: 'orders' }
    const type = `integration.${kind}`
    const { flow } = await flows.saveFlow({ flow: {
      name: `Filter ${kind}`, nodes: [start,
        { id: 'db', name: 'Known order', type, behaviorVersion: version, x: 260,
          configJson: JSON.stringify({ ...base, operation: 'exists' }), pinDataJson: '{"true":[{"id":1}]}' },
        { id: 'yes', type: 'core.noop', x: 540, configJson: '{}' },
        { id: 'no', type: 'core.noop', x: 540, y: 160, configJson: '{}' },
        { id: 'each', type: 'core.loop', behaviorVersion: 2, y: 400, x: 260, configJson: '{"mode":"forEach","batchSize":1}' },
        { id: 'old', name: 'Older step', type, behaviorVersion: version - 1, x: 310, y: 466,
          configJson: JSON.stringify({ ...base, operation: 'select' }) },
        { id: 'inner', name: 'Current step', type, behaviorVersion: version, x: 492, y: 466,
          configJson: JSON.stringify({ ...base, operation: 'select' }) },
      ],
      edges: [{ from: 'start', to: 'db' }, { from: 'db', fromPort: 'true', to: 'yes' }, { from: 'db', fromPort: 'false', to: 'no' },
        { from: 'start', to: 'each' }, { from: 'each', fromPort: 'body', to: 'old' }, { from: 'old', to: 'inner' }],
    } }, auth)
    if (!flow) throw Error('Missing flow')
    await page.goto(`/flows/${flow.id}`)
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const edges = page.locator('.vue-flow__edge')
    const undo = () => page.getByRole('region', { name: 'Flow canvas' }).press('ControlOrMeta+z')

    await openNode(page, 'Known order')
    const output = page.locator('#db-existsOutput')
    await expect(output).toContainText('True and false')
    await expect(page.locator('#db-passWhen')).toHaveCount(0)
    await choose(page, '#db-existsOutput', 'Filter')
    const dialog = page.getByRole('alertdialog')
    for (const loss of ['true → yes', 'false → no', 'Pinned output: true']) await expect(dialog).toContainText(loss)
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
    await expect(dialog).toHaveCount(0)
    await expect(output).toContainText('True and false')
    await expect(edges).toHaveCount(6)
    await choose(page, '#db-existsOutput', 'Filter')
    await dialog.getByRole('button', { name: 'Apply change' }).click()
    // Let the dialog restore focus before Undo refits the canvas.
    await expect(dialog).toHaveCount(0)
    await expect(output).toContainText('Filter')
    await expect(page.locator('#db-passWhen')).toContainText('A row exists')
    await expect(edges).toHaveCount(4)
    await undo()
    await expect(output).toContainText('True and false')
    await expect(edges).toHaveCount(6)

    await openNode(page, 'Older step')
    await choose(page, '#old-operation', 'Row Exists')
    await expect(page.getByText(`Upgrade this node to v${version} to use Row Exists in a loop.`)).toBeVisible()
    await expect(page.locator('#old-operation')).toContainText('Select Rows')
    await openNode(page, 'Current step')
    await choose(page, '#inner-operation', 'Row Exists')
    await expect(page.locator('#inner-existsOutput')).toContainText('Filter')
    await expect(edges).toHaveCount(6)
  })
}

test('explain how to put Row Exists in a loop', async ({ page, baseURL }) => {
  const table = await tableFixture(page, baseURL, 'Wrapped orders', [['Order', Kind.TEXT]], [])
  const flows = createClient(FlowService, createTestTransport(baseURL ?? ''))
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Wrap a check', nodes: [start, { id: 'check', name: 'Known order', type: 'core.internal_table', behaviorVersion: 4, x: 260,
      configJson: JSON.stringify({ operation: 'exists', tableId: table.tableId }) }],
    edges: [{ from: 'start', to: 'check' }],
  } }, table.auth)
  await openFlow(page, flow?.id)
  const tile = page.locator('.rm-node').filter({ hasText: 'Known order' }).locator('.node-tile')
  await tile.click({ button: 'right' })
  await page.getByRole('menuitem', { name: /Loop over items/ }).click()
  await expect(page.getByText('Set Output to Filter to use Row Exists in a loop.')).toBeVisible()
  await openNode(page, 'Known order')
  await choose(page, '#check-exists-output', 'Filter')
  await tile.click({ button: 'right' })
  await page.getByRole('menuitem', { name: /Loop over items/ }).click()
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
})
