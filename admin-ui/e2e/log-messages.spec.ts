import { toJsonString } from '@bufbuild/protobuf'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { RunService, WatchRunResponseSchema } from '../src/gen/wormation/v1/run_pb'
import { createTestTransport } from './transport'

test('Log distinguishes zero matches, skipped branches and partial runs', async ({ baseURL }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const runs = createClient(RunService, transport)
  const conditions = { conditions: [{ left: '{{ $json.status }}', operator: 'stringEquals', right: 'review' }] }
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: 'Log branches',
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'review', type: 'core.log', behaviorVersion: 3, configJson: JSON.stringify({ conditions, level: 'warning', message: 'Review' }) },
      { id: 'branch', type: 'core.if', configJson: JSON.stringify({ conditions }) },
      { id: 'skipped', type: 'core.log', behaviorVersion: 3 },
      { id: 'done', type: 'core.log', behaviorVersion: 3, configJson: '{"level":"error","message":"Saved"}' },
      { id: 'legacy', type: 'core.log', behaviorVersion: 2, configJson: '{"includeItems":false}' },
    ],
    edges: [
      { from: 'start', to: 'review' }, { from: 'review', to: 'branch' },
      { from: 'branch', fromPort: 'true', to: 'skipped' }, { from: 'branch', fromPort: 'false', to: 'done' },
      { from: 'done', to: 'legacy' },
    ],
  } }, caller)
  if (!flow) throw new Error('Missing Log branch fixture')
  const inputJson = JSON.stringify(Array.from({ length: 500 }, () => ({ status: 'ok' })))
  for (const partial of [false, true]) {
    const { runId } = await runs.startRun({
      flowId: flow.id, draft: flow, inputJson, targetNodeId: partial ? 'review' : '',
    }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    const { entries } = await runs.listRunLogs({ runId }, caller)
    expect(entries.map(entry => entry.nodeId)).toEqual(partial ? ['review'] : ['legacy', 'done', 'review'])
    expect(entries.at(-1)).toMatchObject({ total: 500, summary: { matched: 0, level: '', message: '', examples: [] } })
    if (!partial) {
      expect(entries[0]).toMatchObject({ total: 500, availability: 'legacy' })
      expect(entries[1].summary).toMatchObject({ level: 'error', matched: 500, message: 'Saved' })
    }
  }
})

test('Log finds two orders and jumps to the original output page', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const config = {
    message: 'Order {{ $json.id }}: {{ $json.reason }}', level: 'warning',
    conditions: { conditions: [{ left: '{{ $json.status }}', operator: 'stringEquals', right: 'review' }] },
  }
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Log order review',
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'review', name: 'Needs review', type: 'core.log', behaviorVersion: 3, x: 300, configJson: JSON.stringify(config) },
      { id: 'save', type: 'core.noop', x: 600 },
    ],
    edges: [{ from: 'start', to: 'review' }, { from: 'review', to: 'save' }],
  } }, caller)
  if (!flow) throw new Error('Missing Log fixture')
  const orders = Array.from({ length: 500 }, (_, i) => {
    if (i === 36) return { status: 'review', id: 'A-104', reason: 'Missing postcode' }
    if (i === 480) return { status: 'review', id: 'B-208', reason: 'Unrecognized tax region' }
    return { status: 'ok', id: i }
  })
  const { runId } = await runs.startRun({ flowId: flow.id, inputJson: JSON.stringify(orders) }, caller)
  let status: string | undefined
  for await (const event of runs.watchRun({ runId }, caller)) {
    expect(toJsonString(WatchRunResponseSchema, event)).not.toMatch(/Missing postcode|Unrecognized tax region|A-104|B-208/)
    status = event.state?.run?.status
  }
  expect(status).toBe('succeeded')
  await flows.saveFlow({
    flow: { ...flow, nodes: flow.nodes.map(node => node.id === 'review' ? { ...node, name: 'Renamed in draft' } : node) },
    expectedDraftVersion: flow.draftVersion,
  }, caller)
  let dataRequests = 0
  page.on('request', request => { if (request.url().endsWith('/GetNodeData')) dataRequests++ })
  await page.goto(`/flows/${flow.id}?run=${runId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'Logs', exact: true }).click()
  const logs = page.getByRole('tabpanel', { name: 'Logs' })
  await expect(logs).toContainText('Needs review')
  await expect(logs).not.toContainText('Renamed in draft')
  await expect(logs).toContainText('2 of 500 matched')
  await expect(logs).toContainText('Order A-104: Missing postcode')
  await logs.getByLabel('Level').selectOption('error')
  await expect(logs).toContainText('No entries at this level')
  await logs.getByLabel('Level').selectOption('warning')
  await logs.getByRole('button', { name: 'Show 1 more' }).click()
  await expect(logs).toContainText('Order B-208: Unrecognized tax region')
  expect(dataRequests).toBe(0)
  await logs.getByRole('button', { name: 'Inspect item 481' }).click()
  const output = page.getByRole('tabpanel', { name: 'Output', exact: true })
  await expect(output).toContainText('481–500 of 500')
  await expect(output.locator('tr').filter({ hasText: 'B-208' }).getByRole('button', { name: '481' })).toHaveAttribute('aria-pressed', 'true')
})

test('a legacy count in Debug offers a draft upgrade and shows the message on rerun', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: 'Legacy Log',
    nodes: [{ id: 'start', type: 'trigger.start' }, { id: 'log1', type: 'core.log', x: 300 }],
    edges: [{ from: 'start', to: 'log1' }],
  } }, { headers: { Authorization: `Bearer ${token}` } })
  if (!flow) throw new Error('Missing unversioned Log fixture')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'Debug', exact: true }).click()
  const execute = page.getByRole('button', { name: 'Execute', exact: true })
  const logs = page.getByRole('tabpanel', { name: 'Logs' })
  await execute.click()
  await expect(logs).toContainText('only item counts')
  const preview = logs.getByRole('button', { name: 'Preview upgrade to v3' })
  await preview.click()
  await page.getByRole('button', { name: 'Upgrade draft' }).click()
  await expect(preview).toHaveCount(0)
  await page.getByPlaceholder('Order {{ $json.id }}: {{ $json.reason }}').fill('Orders imported')
  await expect(logs).not.toContainText('Orders imported')
  await execute.click()
  await expect(logs).toContainText('Orders imported')
  await expect(logs).not.toContainText('only item counts')
})

test('upgrading a draft is deliberate and previews the selected input', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: 'Log upgrade test',
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'orders', type: 'core.http', x: 300, behaviorVersion: 2, configJson: '{"url":"http://127.0.0.1:18382/items"}' },
      { id: 'log', type: 'core.log', x: 600, behaviorVersion: 2, configJson: '{"includeItems":true}' },
    ],
    edges: [{ from: 'start', to: 'orders' }, { from: 'orders', to: 'log' }],
  } }, { headers: { Authorization: `Bearer ${token}` } })
  if (!flow) throw new Error('Missing Log upgrade fixture')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('.rm-node').filter({ has: page.getByText('Log', { exact: true }) }).locator('.node-tile').dblclick()
  const upgrade = page.getByText('Preview upgrade to v3')
  await upgrade.click()
  await expect(page.getByText(/Log v3 removes Include item contents/)).toBeVisible()
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(page.getByText('Include item contents', { exact: true })).toBeVisible()
  await upgrade.click()
  await page.getByRole('button', { name: 'Upgrade draft' }).click()
  await expect(page.getByText('Include item contents', { exact: true })).toHaveCount(0)
  await page.getByPlaceholder('Order {{ $json.id }}: {{ $json.reason }}').fill('Orders received')
  await page.getByRole('button', { name: 'Load input', exact: true }).click()
  await expect(page.getByText('Matches · Orders received')).toBeVisible()
  await page.getByLabel('Preview with').selectOption({ label: 'Item 2' })
  await page.getByRole('button', { name: 'Debug', exact: true }).click()
  await page.getByRole('button', { name: 'Execute', exact: true }).click()
  const logs = page.getByRole('tabpanel', { name: 'Logs' })
  await expect(logs).toContainText('25 of 25 matched')
  await expect(logs).toContainText('Orders received')
})
