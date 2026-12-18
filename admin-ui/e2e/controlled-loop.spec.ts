import { createClient } from '@connectrpc/connect'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { createServer } from 'node:http'
import { dirname, join } from 'node:path'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { createTestTransport } from './transport'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
test.skip(process.env.E2E_VERSIONED !== '1', 'Requires v2')

test('recover controlled loop after worker loss before and after checkpoint', async ({ baseURL }) => {
  test.skip(!process.env.E2E_LOOP_DRILL, 'Needs isolated external workers')
  test.setTimeout(120000)
  const { E2E_RUNTIME: cwd, E2E_SERVER, E2E_DATABASE_URL, E2E_DRILL_KEY, E2E_POSTGRES } = process.env
  if (!cwd || !E2E_SERVER || !E2E_POSTGRES || !baseURL || !E2E_DRILL_KEY) throw Error('Missing isolated test environment')
  const worker = (id: string) => spawn(join(dirname(E2E_SERVER), 'wormation-worker'), [], {
    cwd, stdio: 'inherit', env: { DATABASE_URL: E2E_DATABASE_URL, WORMATION_CREDENTIALS_PRIVATE_KEY: E2E_DRILL_KEY,
      WORMATION_WORKER_ID: id, WORMATION_WORKER_POLL_SECS: '1' },
  })
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const requests: string[] = []
  const endpoint = createServer((req, res) => {
    requests.push(req.url ?? '')
    if (requests.length === 1) return // Kill the first worker with this request in flight.
    res.setHeader('content-type', 'application/json')
    res.end(JSON.stringify({ more: req.url === '/?after=A', after: 'B' }))
  })
  endpoint.listen(0, '127.0.0.1')
  await once(endpoint, 'listening')
  let active = worker('loop-before')
  try {
    const address = endpoint.address()
    if (!address || typeof address === 'string') throw Error('Missing fixture address')
    await expect.poll(async () => (await flows.listNodeTypes({ includeBehaviorVersions: true }, caller)).types
      .find(t => t.type === 'core.loop' && t.insertionDefault)?.behaviorVersion).toBe(2)
    const { flow } = await flows.saveFlow({ flow: { name: 'Recover API loop', nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'pages', type: 'core.loop', behaviorVersion: 2, configJson: JSON.stringify({
        mode: 'pagination', source: 'read', port: 'main', target: 'query.after', pauseMs: 5000,
        condition: '{{ $json.body.more }}', nextValue: '{{ $json.body.after }}',
      }) },
      { id: 'read', type: 'core.http', configJson: JSON.stringify({
        url: `http://127.0.0.1:${address.port}/`, responseFormat: 'json', query: [{ name: 'after', value: 'A' }],
      }) },
    ], edges: [{ from: 'start', to: 'pages' }, { from: 'pages', fromPort: 'body', to: 'read' }] } }, caller)
    if (!flow) throw Error('Missing flow')
    const { runId } = await runs.startRun({ flowId: flow.id, inputJson: '{}' }, caller)
    const children = async () => (await runs.listChildRuns({ runId, nodeId: 'pages', limit: 10 }, caller)).runs
    await expect.poll(() => requests.length).toBe(1)
    const first = (await children())[0]?.id
    active.kill('SIGKILL')
    await once(active, 'exit')
    execFileSync('docker', ['exec', E2E_POSTGRES, 'psql', '-U', 'wormation', '-c',
      "UPDATE runs SET heartbeat_at=now()-interval '10 minutes' WHERE status='running'"])
    active = worker('loop-retry')
    await expect.poll(async () => (await children()).length, { timeout: 80000 }).toBe(2)
    active.kill('SIGKILL')
    await once(active, 'exit')
    active = worker('loop-after')
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 20000 }).toBe('succeeded')
    const done = await children()
    expect(done).toHaveLength(2)
    expect(done[0]?.id).toBe(first)
    expect(requests).toEqual(['/?after=A', '/?after=A', '/?after=B'])
  } finally {
    active.kill('SIGKILL')
    endpoint.closeAllConnections()
    endpoint.close()
  }
})

for (const kind of ['postgres', 'mysql', 'mariadb']) {
  test(`paginate 250 ${kind} rows in a v2 loop`, async ({ page, baseURL }) => {
    const port = process.env[`E2E_${kind.toUpperCase()}_PORT`]
    test.skip(!port, 'Requires disposable orders.loop_rows')
    if (!port) throw Error('Missing fixture')
    const transport = createTestTransport(baseURL ?? '')
    const { token } = await createClient(AuthService, transport).login(account)
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const flows = createClient(FlowService, transport)
    const runs = createClient(RunService, transport)
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: `${kind} loop`, type: kind === 'postgres' ? 'postgres' : 'mysql',
      fields: { host: '127.0.0.1', port, database: 'orders', username: 'fixture', password: 'fixture', tls: 'disable' },
    }, caller)
    const { flow } = await flows.saveFlow({ flow: {
      name: `${kind} page loop`,
      nodes: [
        { id: 'start', type: 'trigger.start', configJson: '{}' },
        { id: 'pages', type: 'core.loop', x: 250, configJson: '{"batchSize":1}' },
        { id: 'read', type: `integration.${kind}`, x: 300, y: 66, behaviorVersion: 2, configJson: JSON.stringify({
          credential: credential?.id, namespace: kind === 'postgres' ? 'public' : 'orders',
          relation: 'loop_rows', operation: 'select', pagination: true, limit: 100, sort: [{ column: 'id', direction: 'asc' }],
        }) },
        { id: 'process', type: 'core.noop', x: 500, y: 66, configJson: '{}' },
      ], edges: [{ from: 'start', to: 'pages' }, { from: 'pages', fromPort: 'body', to: 'read' }, { from: 'read', to: 'process' }],
    } }, caller)
    if (!flow) throw Error('Missing fixture')
    await page.goto(`/flows/${flow.id}`)
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const edit = page.getByRole('button', { name: 'Frame settings' })
    await edit.click()
    await page.getByText('Preview upgrade to v2').click()
    await page.getByRole('button', { name: 'Cancel', exact: true }).click()
    await expect(page.getByText(/Behavior v1/)).toBeVisible()
    await page.getByText('Preview upgrade to v2').click()
    await page.getByRole('button', { name: 'Upgrade draft' }).click()
    await page.locator('#pages-mode').click()
    await page.getByRole('option', { name: 'Pagination', exact: true }).click()
    await expect(page.locator('#pages-target')).toContainText('offset')
    await expect(page.locator('#pages-batchSize')).toHaveCount(0)
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    await page.reload()
    await edit.click()
    await expect(page.locator('#pages-mode')).toContainText('Pagination')
    if (kind === 'postgres') {
      await page.keyboard.press('Escape')
      const source = page.locator('.vue-flow__node[data-id="read"]')
      await expect(source).toContainText('↻ Control')
      await source.click()
      await page.keyboard.press('Delete')
      await page.getByRole('button', { name: 'Cancel', exact: true }).click()
      await expect(source).toContainText('↻ Control')
      await source.click()
      await page.keyboard.press('Delete')
      await page.getByRole('button', { name: 'Remove binding', exact: true }).click()
      await expect(source).toHaveCount(0)
      await page.keyboard.press('ControlOrMeta+z')
      await expect(source).toContainText('↻ Control')
    }
    const { runId } = await runs.startRun({ flowId: flow.id, inputJson: '{}' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    const children = await runs.listChildRuns({ runId, nodeId: 'pages', limit: 10 }, caller)
    expect(children.total).toBe(3n)
    const ids: number[] = []
    for (const [i, child] of children.runs.entries()) {
      const { itemsJson } = await runs.getNodeData({ runId: child.id, nodeId: 'process', side: DataSide.OUTPUT, limit: 100 }, caller)
      const items: unknown = JSON.parse(itemsJson)
      if (!Array.isArray(items)) throw Error('Expected rows')
      expect(items).toHaveLength(i === 2 ? 50 : 100)
      for (const item of items) ids.push(Number(item.id))
    }
    expect(ids).toEqual(Array.from({ length: 250 }, (_, i) => i + 1))
    const summary = await runs.getNodeData({ runId, nodeId: 'pages', side: DataSide.OUTPUT }, caller)
    expect(JSON.parse(summary.itemsJson)).toEqual([{ completed: true, iterations: 3, itemsProcessed: 250 }])
  })
}
