import { execFileSync } from 'node:child_process'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { create, toBinary } from '@bufbuild/protobuf'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, GetRunResponseSchema, RunService } from '../src/gen/wormation/v1/run_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { grpcSuccess } from './grpc'
import { createTestTransport } from './transport'

test('Execute reuses a saved HTTP chain, and the frame menu clears the manual cache', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  if (!baseURL || !process.env.E2E_POSTGRES) throw Error('Missing isolated smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  let calls = 0
  const fixture = createServer((_, response) => {
    response.writeHead(200, { 'Content-Type': 'application/json' })
    response.end(JSON.stringify({ counter: ++calls }))
  })
  fixture.listen(0, '127.0.0.1')
  await once(fixture, 'listening')
  try {
    const address = fixture.address()
    if (!address || typeof address === 'string') throw Error('Missing HTTP fixture')
    const { flow } = await flows.saveFlow({ flow: {
      name: 'Test Cache Node',
      nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'cache1', type: 'core.cache', behaviorVersion: 1, x: 250, configJson: '{"mode":"preserve","ttlSeconds":10}' },
        { id: 'http1', type: 'core.http', behaviorVersion: 2, x: 300, y: 66, configJson: JSON.stringify({
          method: 'GET', url: `http://127.0.0.1:${address.port}/`, responseFormat: 'auto',
        }) },
        { id: 'set1', type: 'core.set', x: 530, y: 66, configJson: JSON.stringify({
          assignments: [{ name: 'time', value: '{{ $now }}' }],
        }) },
        { id: 'log1', type: 'core.log', behaviorVersion: 3, x: 850, configJson: '{"level":"info","message":"Done"}' },
      ],
      edges: [{ from: 'start', to: 'cache1' }, { from: 'cache1', fromPort: 'body', to: 'http1' },
        { from: 'http1', to: 'set1' }, { from: 'cache1', to: 'log1' }],
    } }, caller)
    if (!flow) throw Error('Missing test flow')
    const flowId = flow.id
    await page.goto(`/flows/${flowId}`)
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    async function execute(hits: number, expectedCalls: number) {
      const button = page.getByRole('button', { name: 'Execute', exact: true })
      await button.click()
      await expect(button).toBeEnabled()
      await expect(page.locator('.frame-heading')).toContainText(hits ? '1 hit · 0 misses' : '0 hits · 1 miss')
      const { runs: [latest] } = await runs.listRuns({ flowId }, caller)
      const { state } = await runs.getRun({ runId: latest.id }, caller)
      expect(state?.nodes.some(n => n.nodeId === 'http1')).toBe(!hits)
      expect(state?.nodes.some(n => n.nodeId === 'log1')).toBe(true)
      expect(calls).toBe(expectedCalls)
      return (await runs.getNodeData({ runId: latest.id, nodeId: 'cache1', side: DataSide.OUTPUT }, caller)).itemsJson
    }
    const first = await execute(0, 1)
    expect(first).toContain('"time"')
    expect(await execute(1, 1)).toBe(first)
    const menu = page.locator('.frame-heading').getByRole('button', { name: 'Node actions' })
    await menu.click()
    await page.getByRole('menuitem', { name: 'Clear cache' }).click()
    await expect(page.getByText('Cleared 1 manual cache entry.')).toBeVisible()
    await expect(page.getByRole('alertdialog')).toHaveCount(0)
    expect(await execute(0, 2)).not.toBe(first)
    await execute(1, 2)
    execFileSync('docker', ['exec', process.env.E2E_POSTGRES, 'psql', '-U', 'wormation', '-c',
      `UPDATE node_cache_entries SET expires_at=now() WHERE flow_id='${flowId}'`])
    await execute(0, 3)
    await createClient(VersionService, transport).publishFlow({ flowId, expectedDraftVersion: flow.draftVersion }, caller)
    await page.reload()
    await execute(0, 4)
    await execute(1, 4)
    await page.locator('.frame-heading').click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Clear cache' }).click()
    await expect(page.getByRole('alertdialog')).toContainText('live and manual')
    await page.getByRole('alertdialog').getByRole('button', { name: 'Clear cache' }).click()
    await expect(page.getByText('Cleared 1 cache entry.')).toBeVisible()
    await execute(0, 5)
  } finally {
    fixture.close()
  }
})

test('a live webhook reuses PostgreSQL → Edit Fields and clear executes the query again', async ({ request, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  const { E2E_POSTGRES, E2E_DATABASE_URL } = process.env
  if (!baseURL || !E2E_POSTGRES || !E2E_DATABASE_URL) throw Error('Missing isolated smoke stack')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const runs = createClient(RunService, transport)
  execFileSync('docker', ['exec', E2E_POSTGRES, 'psql', '-U', 'wormation', '-c', 'CREATE SEQUENCE cache_query_calls'])
  const { credential } = await createClient(CredentialService, transport).createCredential({
    name: 'Cache query fixture', type: 'postgres', fields: {
      host: '127.0.0.1', port: new URL(E2E_DATABASE_URL).port, username: 'wormation',
      password: 'wormation', database: 'wormation', tls: 'disable',
    },
  }, caller)
  if (!credential) throw Error('Missing credential')
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Cache SQL', settings: { dataPolicy: DataPolicy.FULL },
    nodes: [
      { id: 'web', type: 'trigger.webhook', behaviorVersion: 2, configJson: '{"path":"cache-sql","responseMode":"whenFinished","useRawData":true}' },
      { id: 'cache', type: 'core.cache', behaviorVersion: 1, configJson: '{"mode":"preserve","ttlSeconds":3600}' },
      { id: 'db', type: 'integration.postgres', behaviorVersion: 3, configJson: JSON.stringify({
        operation: 'query', credential: credential.id, sql: "SELECT nextval('cache_query_calls')::integer AS counter",
      }) },
      { id: 'format', type: 'core.set', configJson: JSON.stringify({
        keepOnlySet: true, assignments: [{ name: 'value', value: '{{ $json.counter * 2 }}' }],
      }) },
    ],
    edges: [{ from: 'web', to: 'cache' }, { from: 'cache', fromPort: 'body', to: 'db' }, { from: 'db', to: 'format' }],
  } }, caller)
  if (!flow) throw Error('Missing saved workflow')
  const flowId = flow.id
  const publication = await versions.publishFlow({ flowId, expectedDraftVersion: flow.draftVersion }, caller)
  const expectedPublishedVersion = publication.flow?.publishedVersion
  await versions.setFlowActive({ flowId, enabled: true, expectedPublishedVersion }, caller)
  async function check(qty: number, value: number, hits: number) {
    const response = await request.post('http://127.0.0.1:18380/webhook/default/cache-sql', { data: { qty } })
    expect(response.status()).toBe(200)
    expect(await response.json()).toEqual({ value })
    const { runs: [run] } = await runs.listRuns({ flowId }, caller)
    const { state } = await runs.getRun({ runId: run.id }, caller)
    expect(state?.nodes.find(n => n.nodeId === 'cache')?.cacheSummary?.hits).toBe(hits)
  }
  await check(2, 2, 0)
  await check(2, 2, 1)
  await check(3, 4, 0)
  await flows.clearNodeCache({ flowId, nodeId: 'cache', expectedPublishedVersion }, caller)
  await check(2, 6, 0)
})

test('wrap a public GET, save, reopen, clear the published Cache and unwrap', async ({ page, browser, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  if (!baseURL) throw Error('Missing test URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Cache fixture',
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'get', type: 'core.http', behaviorVersion: 2, x: 250, configJson: JSON.stringify({
        url: 'https://catalog.example.org/product', responseFormat: 'json',
        query: [{ name: 'sku', value: '{{ $json.sku }}' }],
      }) },
    ],
    edges: [{ from: 'start', to: 'get' }],
  } }, caller)
  if (!flow) throw Error('Missing test flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const request = page.locator('.vue-flow__node[data-id="get"] .rm-node')
  await request.click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Wrap in Cache' }).click()
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  await page.getByLabel('Output mode').selectOption('lookup')
  await expect(page.getByText('Cache inputs: sku')).toBeVisible()
  await page.getByLabel('Result field', { exact: true }).fill('product')
  await page.keyboard.press('Escape')
  await page.keyboard.press('ControlOrMeta+s')
  const saved = async () => (await flows.getFlow({ id: flow.id }, caller)).flow
  await expect.poll(async () => (await saved())?.nodes.find(n => n.type === 'core.cache')?.configJson).toContain('product')
  const draft = await saved()
  const cache = draft?.nodes.find(n => n.type === 'core.cache')
  if (!draft || !cache) throw Error('Missing Cache frame')
  const runs = createClient(RunService, transport)
  await expect(runs.startRun({ flowId: flow.id, draft, breakpointNodeIds: ['get'] }, caller))
    .rejects.toThrow(/breakpoints require/)
  const versions = createClient(VersionService, transport)
  await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: draft.draftVersion }, caller)
  await expect(flows.clearNodeCache({ flowId: flow.id, nodeId: cache.id, expectedPublishedVersion: draft.draftVersion + 1n }, caller))
    .rejects.toThrow(/Published Cache changed/)
  const team = createClient(TeamService, transport)
  const email = `cache-${crypto.randomUUID()}@example.test`
  const invite = await team.invite({ email, role: 'viewer' }, caller)
  await team.redeemInvitation({ token: invite.token, displayName: 'Viewer', password: account.password })
  const reader = await createClient(AuthService, transport).login({ ...account, email })
  const viewerAuth = { headers: { Authorization: `Bearer ${reader.token}` } }
  expect((await flows.getFlow({ id: flow.id }, viewerAuth)).publishedCacheNodes).toEqual([])
  await expect(flows.clearNodeCache({ flowId: flow.id, nodeId: cache.id, expectedPublishedVersion: draft.draftVersion }, viewerAuth))
    .rejects.toThrow(/permission_denied/)
  const viewer = await browser.newPage({ baseURL })
  try {
    await viewer.goto(`/flows/${flow.id}`)
    await viewer.getByLabel('Email', { exact: true }).fill(email)
    await viewer.getByLabel('Password', { exact: true }).fill(account.password)
    await viewer.getByRole('button', { name: 'Sign in', exact: true }).click()
    await viewer.getByTitle('Frame settings').click()
    await expect(viewer.getByLabel('Result field', { exact: true })).toBeDisabled()
    await expect(viewer.getByRole('button', { name: 'Clear cache' })).toHaveCount(0)
  } finally {
    await viewer.close()
  }
  await page.reload()
  await page.getByRole('button', { name: 'Collapse frame' }).click()
  await expect(request).toBeHidden()
  await page.getByRole('button', { name: 'Expand frame' }).click()
  await expect(request).toBeVisible()
  await page.getByTitle('Frame settings').click()
  await page.getByRole('button', { name: 'Clear cache' }).click()
  // Another editor publishes while confirmation is open. The old action
  // must fail and the next confirmation must identify the new revision.
  const previous = await saved()
  if (!previous) throw Error('Missing publication')
  const { flow: revision } = await flows.saveFlow({
    flow: { ...previous, name: 'Revised catalog' }, expectedDraftVersion: previous.draftVersion,
  }, caller)
  if (!revision) throw Error('Missing revision')
  await versions.publishFlow({
    flowId: flow.id, expectedDraftVersion: revision.draftVersion, expectedPublishedVersion: previous.publishedVersion,
  }, caller)
  await page.getByRole('alertdialog').getByRole('button', { name: 'Clear cache' }).click()
  await expect(page.getByText(/Published Cache changed/)).toBeVisible()
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  await page.getByRole('button', { name: 'Clear cache' }).click()
  await expect(page.getByRole('alertdialog')).toContainText(`Revised catalog” v${revision.draftVersion}`)
  await page.getByRole('alertdialog').getByRole('button', { name: 'Clear cache' }).click()
  await expect(page.getByText('Cleared 0 cache entries.')).toBeVisible()
  expect((await saved())?.draftVersion).toBe(revision.draftVersion)
  const { flow: restored } = await versions.restoreVersion({
    flowId: flow.id, expectedDraftVersion: revision.draftVersion, version: draft.draftVersion,
  }, caller)
  if (!restored) throw Error('Missing restored draft')
  await versions.publishFlow({
    flowId: flow.id, expectedDraftVersion: restored.draftVersion, expectedPublishedVersion: revision.draftVersion,
  }, caller)
  await expect(flows.clearNodeCache({ flowId: flow.id, nodeId: cache.id, expectedPublishedVersion: draft.draftVersion }, caller))
    .rejects.toThrow(/Published Cache changed/)
  await page.keyboard.press('Escape')
  await page.getByTitle('Unwrap Cache').click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Unwrap Cache', exact: true }).click()
  await expect(page.getByTitle('Unwrap Cache')).toHaveCount(0)
  await expect(request).toBeVisible()
  await page.getByRole('region', { name: 'Flow canvas' }).press('ControlOrMeta+z')
  await expect(page.getByTitle('Unwrap Cache')).toBeVisible()

  // Replay only the inspector's protobuf responses. Worker integration tests
  // exercise both paths with a counted transport and real PostgreSQL entries.
  for (const mode of ['manual', 'trigger']) {
    const id = crypto.randomUUID()
    const finishedAt = new Date().toISOString()
    const hits = mode === 'trigger' ? 3 : 0
    const bypasses = 3 - hits
    const response = create(GetRunResponseSchema, {
      definition: draft,
      state: {
        run: { id, flowId: flow.id, mode, status: 'succeeded', finishedAt, createdAt: finishedAt, dataDiscarded: true },
        nodes: [{ nodeId: cache.id, status: 'succeeded', finishedAt, itemCounts: { main: 3n },
          cacheSummary: { hits, bypasses, reasons: bypasses ? ['outside_saved_draft'] : [] } }],
      },
    })
    await page.route('**/wormation.v1.RunService/GetRun', route => grpcSuccess(route, toBinary(GetRunResponseSchema, response)), { times: 1 })
    await page.goto(`/flows/${flow.id}?run=${id}`)
    await expect(page.locator('.frame-heading')).toContainText(`${hits} hits`)
    await page.getByTitle('Frame settings').click()
    await expect(page.getByText(`Cache · ${hits} hits · 0 misses · 0 reused · ${bypasses} bypassed`)).toBeVisible()
    if (bypasses) await expect(page.getByText(/Save the draft and execute the full flow/)).toBeVisible()
    await expect(page.getByRole('button', { name: 'Clear cache' })).toHaveCount(0)
  }
})

test('build a two-step Cache from the palette, save, reopen and unwrap', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  if (!baseURL) throw Error('Missing test URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Cache quick add',
    nodes: [{ id: 'start', type: 'trigger.start' }],
  } }, caller)
  if (!flow) throw Error('Missing test flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const start = page.locator('.vue-flow__node[data-id="start"]')
  await start.locator('.vue-flow__handle-right').first().hover()
  await start.getByRole('button', { name: /Add a node after/ }).first().click()
  const search = page.getByRole('combobox', { name: 'Search nodes' })
  await search.fill('Cache')
  await search.press('Enter')
  await expect(page.getByLabel('Output mode')).toHaveValue('preserve')
  await expect(page.getByRole('button', { name: 'Clear cache' })).toHaveCount(0)
  await page.keyboard.press('Escape')
  for (const id of ['noop1', 'noop2']) {
    await page.getByRole('button', { name: 'Add step inside Cache' }).click()
    const choices = page.getByRole('listbox')
    await search.fill('PostgreSQL')
    await expect(choices.getByRole('option', { name: /PostgreSQL/ }).first()).toBeVisible()
    await search.fill('Wait')
    await expect(choices.getByRole('option', { name: /^Wait\b/ })).toHaveCount(0)
    await search.fill('No Operation')
    await search.press('Enter')
    await expect(page.locator(`.vue-flow__node[data-id="${id}"]`)).toBeVisible()
    await expect(page.getByRole('button', { name: 'Load input', exact: true })).toHaveCount(0)
    await expect(page.getByRole('tab', { name: 'Settings', exact: true })).toBeVisible()
    await page.keyboard.press('Escape')
  }
  await page.getByTitle('Frame settings').click()
  await expect(page.getByRole('checkbox', { name: /Allow a hit/ })).toHaveCount(0)
  await page.keyboard.press('Escape')
  await page.keyboard.press('ControlOrMeta+s')
  await expect.poll(async () => (await flows.getFlow({ id: flow.id }, caller)).flow?.edges.length).toBe(3)
  const draft = (await flows.getFlow({ id: flow.id }, caller)).flow
  if (!draft) throw Error('Missing Cache draft')
  const versions = createClient(VersionService, transport)
  await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: draft.draftVersion }, caller)
  await page.reload()
  await expect(page.locator('.frame-heading')).toContainText('2 steps')
  await page.locator('.vue-flow__node[data-id="noop2"] .rm-node').click({ button: 'right' })
  await expect(page.getByRole('menuitem', { name: 'Wrap in Cache' })).toHaveCount(0)
  await page.keyboard.press('Escape')
  await page.getByTitle('Unwrap Cache').click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Unwrap Cache' }).click()
  await expect(page.locator('.frame-heading')).toHaveCount(0)
  await page.keyboard.press('ControlOrMeta+s')
  await expect.poll(async () => (await flows.getFlow({ id: flow.id }, caller)).flow?.edges.map(e => [e.from, e.to]))
    .toEqual([['noop1', 'noop2'], ['start', 'noop1']])
  await page.reload()
  for (const id of ['noop1', 'noop2']) {
    await page.locator(`.vue-flow__node[data-id="${id}"] .rm-node`).click({ modifiers: ['Shift'] })
  }
  await page.locator('.vue-flow__node[data-id="noop1"] .rm-node').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Wrap in Cache' }).click()
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  await expect(page.locator('.frame-heading')).toContainText('2 steps')
  await page.keyboard.press('Escape')
  await page.locator('.vue-flow__node[data-id="noop1"] .rm-node').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Delete node' }).click()
  await expect(page.locator('.frame-heading')).toContainText('1 step')
  await page.getByTitle('Frame settings').click()
  await expect(page.getByRole('checkbox', { name: /Allow a hit/ })).toHaveCount(0)
  await page.keyboard.press('Escape')
  await page.keyboard.press('ControlOrMeta+s')
  await expect.poll(async () => (await flows.getFlow({ id: flow.id }, caller)).flow?.edges.find(e => e.fromPort === 'body')?.to)
    .toBe('noop2')
})

test('wrap a write immediately and explain skipped actions in settings', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  if (!baseURL) throw Error('Missing test URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Ineligible lookup',
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'write', type: 'core.http', behaviorVersion: 2, x: 250, configJson: JSON.stringify({
        method: 'POST', url: 'https://catalog.example.org/product', responseFormat: 'json',
      }) },
    ],
    edges: [{ from: 'start', to: 'write' }],
  } }, caller)
  if (!flow) throw Error('Missing test flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('.vue-flow__node[data-id="write"]').getByRole('button', { name: 'Node actions' }).press('Enter')
  await page.getByRole('menuitem', { name: 'Wrap in Cache' }).press('Enter')
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  await expect(page.getByText(/including writes and messages/)).toBeVisible()
  await expect(page.locator('.frame-heading')).toHaveCount(1)
})
