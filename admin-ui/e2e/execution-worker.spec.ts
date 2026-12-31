import { execFileSync } from 'node:child_process'
import { toBinary } from '@bufbuild/protobuf'
import { Code, createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { ListExecutionsResponseSchema, RunService } from '../src/gen/wormation/v1/run_pb'
import { SystemService } from '../src/gen/wormation/v1/system_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { grpcSuccess } from './grpc'
import { createTestTransport } from './transport'

test.use({ trace: 'off' })

test('operators can identify execution workers without directory access', async ({ page, baseURL, request }) => {
  const postgres = process.env.E2E_POSTGRES
  if (!postgres) throw Error('Missing isolated smoke stack')
  const transport = createTestTransport(baseURL ?? '')
  const auth = createClient(AuthService, transport)
  const runs = createClient(RunService, transport)
  const team = createClient(TeamService, transport)
  const session = (token: string) => ({ headers: { Authorization: `Bearer ${token}` } })
  const admin = session((await auth.login({ email: 'smoke@example.test', password: 'browser-smoke-password' })).token)
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: `Workers ${crypto.randomUUID()}`, nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' }],
  } }, admin)
  if (!flow) throw Error('Missing flow')
  const { runId } = await runs.startRun({ flowId: flow.id, draft: flow }, admin)
  const filters = { flowId: flow.id, limit: 2 }
  await expect.poll(async () => (await runs.listExecutions(filters, admin)).executions[0]?.status).toBe('succeeded')

  // Keep the real run first, followed by a missing label and a long ID on the next page.
  const longId = `worker-${'x'.repeat(100)}`
  execFileSync('docker', ['exec', postgres, 'psql', '-U', 'wormation', '-v', 'ON_ERROR_STOP=1', '-c', `
    SET wormation.behavior_epoch = '1';
    SET wormation.approval_version = '2';
    INSERT INTO runs(tenant_id,flow_id,trigger,definition,status,created_at,finished_at,worker_id)
    SELECT tenant_id,flow_id,trigger,definition,status,created_at - n * interval '1 minute',finished_at,
           CASE WHEN n = 20 THEN '${longId}' WHEN n > 1 THEN 'worker-a' END
      FROM runs CROSS JOIN generate_series(1,20) n WHERE id = '${runId}'`])

  const account = { email: `operator-${crypto.randomUUID()}@example.test`, password: 'worker-test-password' }
  const invite = await team.invite({ email: account.email, role: 'operator' }, admin)
  await team.redeemInvitation({ token: invite.token, displayName: 'Operator', password: account.password })
  const operator = session((await auth.login(account)).token)
  await expect(createClient(SystemService, transport).listWorkers({}, operator)).rejects.toMatchObject({ code: Code.PermissionDenied })
  const result = await runs.listExecutions(filters, operator)
  const first = result.executions[0]
  if (!first?.workerId) throw Error('Missing ID for completed execution')
  const worker = first.workerId
  expect(result.executions[1]?.workerId).toBeUndefined()
  const grant = await auth.issueApiToken({ name: 'Worker check', scopes: ['runs:read'] }, admin)
  try {
    const response = await request.post('/mcp', {
      headers: { ...session(grant.token).headers, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
      data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'list_executions', arguments: { flow_id: flow.id, limit: filters.limit } } },
    })
    expect(await response.json()).toMatchObject({ result: { structuredContent: {
      executions: result.executions.map(row => ({ id: row.id, worker_id: row.workerId ?? null })),
    } } })
  } finally {
    await auth.revokeApiToken({ id: grant.metadata?.id }, admin)
  }

  // Simulate the same run before handoff. Refresh should replace its worker in place.
  first.workerId = 'previous-worker'
  first.status = 'running'
  await page.route('**/wormation.v1.RunService/ListExecutions',
    route => grpcSuccess(route, toBinary(ListExecutionsResponseSchema, result)), { times: 1 })
  await page.goto(`/executions?flow=${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByRole('columnheader', { name: 'Worker' })).toBeVisible()
  await expect(page.getByRole('cell', { name: 'previous-worker' })).toBeVisible()
  await page.getByRole('button', { name: 'Refresh' }).click()
  await expect(page.getByRole('cell', { name: worker })).toBeVisible()
  for (const width of [1024, 375]) {
    await page.setViewportSize({ width, height: 850 })
    await expect(page.getByText(worker, { exact: true }).filter({ visible: true })).toHaveCount(1)
    await expect(page.getByText('Worker unavailable').filter({ visible: true })).toHaveCount(1)
    await page.getByRole('button', { name: 'Next', exact: true }).click()
    await expect(page.getByText(longId, { exact: true }).filter({ visible: true })).toHaveCount(1)
    const open = page.getByRole('link', { name: /^Open execution/ })
    await expect(open).toBeVisible()
    expect(await open.evaluate(el => el.getBoundingClientRect().right <= window.innerWidth)).toBe(true)
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true)
    await page.getByRole('button', { name: 'Refresh' }).click()
  }
  await page.getByRole('link', { name: /^Open execution/ }).first().click()
  await expect(page).toHaveURL(new RegExp(`run=${runId}`))
})
