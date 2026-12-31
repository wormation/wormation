import { execFileSync } from 'node:child_process'
import { readFile } from 'node:fs/promises'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { ApprovalStatus, DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

test('reordering Approval decisions moves connected outputs and preserves pending reviews', async ({ baseURL, page }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  test.setTimeout(60000)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const versions = createClient(VersionService, transport)
  const outcomes = [
    { key: 'escalate', label: 'Escalate' },
    { key: 'request_changes', label: 'Request changes', fields: [
      { key: 'reason', label: 'Reason', kind: 'text' },
      { key: 'priority', label: 'Priority', kind: 'choice', required: true,
        choices: [{ key: 'low', label: 'Low' }, { key: 'high', label: 'High' }] },
    ] },
  ]
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Order approval decisions', settings: { dataPolicy: DataPolicy.FULL },
    nodes: [
      { id: 'start', type: 'trigger.start', pinDataJson: '{"main":[{"sku":"A1"}]}' },
      { id: 'gate', type: 'core.approval', behaviorVersion: 2, x: 230, configJson: JSON.stringify({
        approverEmail: account.email, prompt: 'Check the quote', review: { includeAnswers: true, outcomes },
      }) },
      { id: 'buyer', type: 'core.noop', x: 540 },
      { id: 'manager', type: 'core.noop', x: 540, y: 200 },
    ],
    edges: [{ from: 'start', to: 'gate' }, { from: 'gate', fromPort: 'request_changes', to: 'buyer' },
      { from: 'gate', fromPort: 'escalate', to: 'manager' }],
  } }, caller)
  if (!flow) throw new Error('Missing approval fixture')
  const flowId = flow.id
  await versions.publishFlow({ flowId, expectedDraftVersion: flow.draftVersion }, caller)
  async function openRequest() {
    const { runId } = await runs.startRun({ flowId }, caller)
    await expect.poll(async () => (await runs.listApprovals({ runId }, caller)).approvals).toHaveLength(1)
    return runId
  }
  const pending = await openRequest()
  await page.goto(`/flows/${flowId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  await button('Sign in').click()
  const gate = page.locator('.vue-flow__node[data-id="gate"]')
  const original = ['escalate', 'request_changes']
  const reordered = ['request_changes', 'escalate']
  async function checkCanvas(keys: string[]) {
    const ports = ['approved', 'rejected', ...keys, 'timeout']
    await expect(gate.locator('.port-label.out')).toHaveText(ports)
    // Measure the rendered handles and paths: reordering leaves the port count unchanged.
    await expect.poll(() => gate.evaluate(node =>
      Array.from(node.querySelectorAll('.vue-flow__handle-right'))
        .sort((a, b) => a.getBoundingClientRect().top - b.getBoundingClientRect().top)
        .map(handle => handle.getAttribute('title')))).toEqual(ports)
    for (const [key, target] of [['request_changes', 'buyer'], ['escalate', 'manager']]) {
      const path = page.locator(`.vue-flow__edge[data-id="gate:${key}->${target}:main"] .vue-flow__edge-path`)
      await expect.poll(() => path.evaluate((edge, key) => {
        const handle = document.querySelector(`.vue-flow__node[data-id="gate"] .vue-flow__handle-right[title="${key}"]`)
        if (!(edge instanceof SVGPathElement) || !handle) throw new Error('Missing connected output')
        const transform = edge.getScreenCTM()
        if (!transform) throw new Error('Missing canvas transform')
        const box = handle.getBoundingClientRect()
        return Math.abs(edge.getPointAtLength(0).matrixTransform(transform).y - box.top - box.height / 2)
      }, key)).toBeLessThan(2)
    }
  }
  await gate.locator('.node-tile').dblclick()
  const change = button('Reorder decision Request changes')
  await checkCanvas(original)
  await change.dragTo(button('Reorder decision Escalate'))
  await checkCanvas(reordered)
  await button('Undo').click()
  await checkCanvas(original)
  await button('Redo').click()
  await checkCanvas(reordered)
  await change.press('ArrowDown')
  await checkCanvas(original)
  await change.press('ArrowUp')
  await expect(change).toBeFocused()
  await checkCanvas(reordered)
  await button('Expand node details').click()
  await page.getByText('Request changes · request_changes', { exact: true }).click()
  const description = page.locator('.cm-content[aria-label="Request changes description"]')
  await page.getByTitle('Insert, drag or copy $json.sku', { exact: true }).dragTo(description)
  await expect(description).toContainText('$json.sku')
  await button('Reorder input Priority').dragTo(button('Reorder input Reason'))
  await button('Reorder option High').dragTo(button('Reorder option Low'))
  await button('Restore sidebar').click()
  await checkCanvas(reordered)
  await page.keyboard.press('Escape')
  await button('Save draft*').click()
  await expect(button('Save draft')).toBeVisible()
  await page.reload()
  await checkCanvas(reordered)
  const saved = (await flows.getFlow({ id: flowId }, caller)).flow
  if (!saved) throw new Error('Missing saved draft')
  await versions.publishFlow({ flowId, expectedDraftVersion: saved.draftVersion, expectedPublishedVersion: flow.draftVersion }, caller)
  const current = await openRequest()
  for (const runId of [pending, current]) {
    await page.goto(`/approvals?run=${runId}`)
    await expect(page.getByRole('radio')).toHaveCount(4)
    const keys = runId === pending ? original : reordered
    expect(await page.getByRole('radio').evaluateAll(radios => radios.map(r => r.getAttribute('value'))))
      .toEqual(['approved', 'rejected', ...keys])
    await page.getByRole('radio', { name: /Request changes/ }).check()
    await expect(page.locator('.answer').first()).toHaveId(runId === pending ? 'answer-reason' : 'answer-priority')
    await expect(page.locator('#answer-priority')).toHaveValue('')
    await expect(page.locator('#answer-priority option').nth(1)).toHaveText(runId === pending ? 'Low' : 'High')
  }
  await page.locator('#answer-priority').selectOption('high')
  await button('Review decision').click()
  await button('Confirm Request changes').click()
  await expect.poll(async () => (await runs.getRun({ runId: current }, caller)).state?.run?.status).toBe('succeeded')
  const output = await runs.getNodeData({ runId: current, nodeId: 'buyer', side: DataSide.OUTPUT }, caller)
  expect(JSON.parse(output.itemsJson)).toMatchObject([{ decision: { outcome: 'request_changes', answers: { priority: 'high' } } }])
  await runs.cancelRun({ runId: pending }, caller)
})

test('import the approval smoke flow and close an open confirmation when another session decides', async ({ baseURL, page }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const runs = createClient(RunService, transport)
  const example = await readFile(new URL('../../examples/node-smoke-tests/fixtures/09-approval-v2.json', import.meta.url), 'utf8')
  const { flowIds: [flowId] } = await createClient(VersionService, transport).importBundle({
    bundleJson: example.replace('approver@example.invalid', account.email),
  }, caller)
  const { runId } = await runs.startRun({ flowId }, caller)
  const task = async () => (await runs.listApprovals({ runId }, caller)).approvals[0]
  await expect.poll(task).toBeDefined()
  await page.goto(`/approvals?run=${runId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByText('Check SKU LAP-14-BLK for customer 000742.')).toBeVisible()
  await page.getByRole('radio', { name: /Approve/ }).press('Space')
  await page.getByLabel('Cost center (required)').fill('00023')
  await page.getByRole('button', { name: 'Review decision' }).press('Enter')
  const dialog = page.getByRole('dialog')
  await expect(dialog).toContainText('00023')
  await runs.submitApprovalDecision({
    approvalId: (await task()).id, outcome: 'rejected',
    answers: [{ key: 'reason', value: { case: 'text', value: 'Over budget' } }],
  }, caller)
  await expect(dialog).toBeHidden({ timeout: 10000 })
  await expect(page.getByRole('article').getByText('Rejected', { exact: true })).toBeVisible()
  await expect(page.getByRole('radio')).toHaveCount(0)
  await expect(page.getByRole('tab', { name: 'Completed' })).toHaveAttribute('aria-selected', 'true')
  await page.getByRole('tab', { name: 'Pending' }).click()
  await expect(page.getByText('No pending approvals.')).toBeVisible()
  await page.goto(`/approvals?run=${runId}`)
  await expect(page.getByRole('tab', { name: 'Completed' })).toHaveAttribute('aria-selected', 'true')
  await expect(page.getByRole('article').getByText('Rejected', { exact: true })).toBeVisible()
  await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
  const output = await runs.getNodeData({ runId, nodeId: 'notify', side: DataSide.OUTPUT }, caller)
  expect(JSON.parse(output.itemsJson)).toEqual([{
    decision: { outcome: 'rejected', answers: { reason: 'Over budget' } },
    items: [{ requestId: 'PR-1044', sku: 'LAP-14-BLK', customerNumber: '000742' }],
  }])

  await test.step('page through 61 completed reviews while keeping the run filter', async () => {
    const db = process.env.E2E_POSTGRES
    if (!db || !/^[0-9a-f-]{36}$/.test(runId)) throw Error('Missing isolated test database')
    execFileSync('docker', ['exec', db, 'psql', '-U', 'wormation', '-v', 'ON_ERROR_STOP=1', '-c', `
      INSERT INTO run_approvals(tenant_id,run_id,node_id,approver_id,prompt,created_at,expires_at,status,decided_by,decided_at)
      SELECT tenant_id,run_id,'archive_'||i,approver_id,'Archived request '||i,
             created_at-i*interval '1 minute',expires_at,'approved',decided_by,decided_at
        FROM run_approvals CROSS JOIN generate_series(1,60) i WHERE run_id='${runId}'`])
    await page.reload()
    const pager = page.getByRole('group', { name: 'Approval pages' })
    const first = pager.getByRole('button', { name: 'First page' })
    const prev = pager.getByRole('button', { name: 'Previous page' })
    const next = pager.getByRole('button', { name: 'Next page' })
    const rows = page.getByRole('group', { name: 'Requests on this page' }).getByRole('button')
    await expect(pager).toHaveText('Page 1')
    await expect(rows).toHaveCount(30)
    await expect(first).toBeDisabled()
    await expect(prev).toBeDisabled()
    await next.click()
    await expect(pager).toHaveText('Page 2')
    await expect(rows.first()).toContainText('Archived request 30')
    await next.click()
    await expect(pager).toHaveText('Page 3')
    await expect(rows).toHaveCount(1)
    await expect(rows.first()).toContainText('Archived request 60')
    await expect(page.getByRole('heading', { name: 'Archived request 60' })).toBeVisible()
    await rows.first().click()
    await expect(page.locator('#current-approval')).toBeFocused()
    const linked = new URL(page.url())
    linked.searchParams.delete('offset')
    await expect(next).toBeDisabled()
    await prev.click()
    await expect(pager).toHaveText('Page 2')
    await first.click()
    await expect(pager).toHaveText('Page 1')
    await next.click()
    await expect(pager).toHaveText('Page 2')
    await page.getByRole('tab', { name: 'Pending' }).click()
    await expect(page.getByText('No pending approvals.')).toBeVisible()
    expect(new URL(page.url()).searchParams.get('run')).toBe(runId)
    await page.getByRole('tab', { name: 'Completed' }).click()
    await expect(pager).toHaveText('Page 1')
    await page.setViewportSize({ width: 375, height: 812 })
    await page.goto(linked.toString())
    await expect(page.getByRole('heading', { name: 'Archived request 60' })).toBeVisible()
    await expect(rows).toHaveCount(30)
    await expect(pager).toHaveText('Page 1')
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375)
  })
})

test('review a weekend purchase on v7 after publishing v8 and editing v9', async ({ baseURL, page, request }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  test.setTimeout(90000)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const versions = createClient(VersionService, transport)
  const config = {
    approverEmail: account.email, prompt: '{{ $json.requestId }}', timeoutSeconds: 604800,
    review: {
      description: 'Check SKU {{ $json.sku }} for customer {{ $json.customerNumber }}.',
      includeAnswers: true,
      outcomes: [
        { key: 'approved', label: 'Approve', fields: [{ key: 'cost_center', label: 'Cost center', kind: 'text', required: true }] },
        { key: 'rejected', label: 'Reject', fields: [{ key: 'reason', label: 'Reason', kind: 'text', required: true }] },
        { key: 'request_changes', label: 'Request changes', description: 'Ask the buyer to update the quote.',
        fields: [{ key: 'reason', label: 'Reason', kind: 'text', required: true }, { key: 'due_date', label: 'Quote due by', kind: 'date' }] }],
    },
  }
  const web = { id: 'web', type: 'trigger.webhook', behaviorVersion: 2, configJson: '{"path":"weekend-approval","useRawData":true}' }
  const gate = { id: 'manager', name: 'Manager review', type: 'core.approval', x: 250, behaviorVersion: 2, configJson: JSON.stringify(config) }
  const order = { id: 'order', type: 'core.noop', name: 'Create purchase order', x: 500 }
  const buyer = { id: 'buyer', type: 'core.noop', name: 'Return to buyer', x: 500, y: 180 }
  const finance = { ...gate, id: 'finance', name: 'Finance review', configJson: JSON.stringify({ ...config, review: {}, prompt: 'Finance review' }) }
  const notify = { id: 'notify', type: 'core.noop', name: 'Notify requester', x: 500, y: 360 }
  const escalation = { id: 'escalation', type: 'core.noop', name: 'Escalate to purchasing', x: 500, y: 540 }
  const edges = [{ from: 'manager', fromPort: 'approved', to: 'order' }, { from: 'manager', fromPort: 'request_changes', to: 'buyer' },
    { from: 'manager', fromPort: 'rejected', to: 'notify' }, { from: 'manager', fromPort: 'timeout', to: 'escalation' }]
  let flowId = ''
  async function save(v: number) {
    const { flow } = await flows.saveFlow({ expectedDraftVersion: BigInt(v - 1), flow: {
      id: flowId, name: `Purchase request ${v}`, settings: { dataPolicy: DataPolicy.FULL },
      nodes: v === 9 ? [web, order] : [web, gate, order, buyer, notify, escalation, ...v === 8 ? [finance] : []],
      edges: v === 9 ? [{ from: 'web', to: 'order' }] : [...edges, ...v === 8
        ? [{ from: 'web', to: 'finance' }, { from: 'finance', fromPort: 'approved', to: 'manager' }]
        : [{ from: 'web', to: 'manager' }]],
    } }, caller)
    if (!flow) throw new Error('Missing saved draft')
    flowId = flow.id
    expect(flow.draftVersion).toBe(BigInt(v))
  }
  for (let v = 1; v <= 7; v++) await save(v)
  await versions.publishFlow({ flowId, expectedDraftVersion: 7n }, caller)
  await versions.setFlowActive({ flowId, expectedPublishedVersion: 7n, enabled: true }, caller)
  const data = { requestId: 'PR-1044', sku: 'LAP-14-BLK', customerNumber: '000742' }
  const preview = await flows.previewExpression({
    expression: config.review.description, draftItemJson: JSON.stringify(data),
  }, caller)
  expect(JSON.parse(preview.resultJson)).toBe('Check SKU LAP-14-BLK for customer 000742.')
  expect((await runs.listRuns({ flowId }, caller)).runs).toHaveLength(0)
  async function purchase() {
    const response = await request.post('/webhook/default/weekend-approval', { data })
    expect(response.status()).toBe(202)
    const { runs: [run] } = await runs.listRuns({ flowId }, caller)
    const task = async () => (await runs.listApprovals({ runId: run.id }, caller)).approvals[0]
    await expect.poll(task).toBeDefined()
    return await task()
  }
  const first = await purchase()
  const approve = await purchase()
  const reject = await purchase()
  const expire = await purchase()
  expect(Date.parse(expire.expiresAt) - Date.parse(expire.createdAt)).toBe(604800000)
  await save(8)
  const diff = await versions.compareVersions({ flowId, publicationReview: true, fromVersion: 7n, toVersion: 8n }, caller)
  expect(diff.pendingApprovals).toBe(4n)
  expect((await runs.listPendingApprovalRuns({ flowId }, caller)).runs[0].runId).toBe(first.runId)
  await versions.publishFlow({ flowId, expectedDraftVersion: 8n, expectedPublishedVersion: 7n }, caller)
  await save(9)
  const current = await purchase()
  expect(current.nodeId).toBe('finance')
  expect(current.flowVersion).toBe(8n)
  expect((await runs.listPendingApprovalRuns({ flowId }, caller)).runs).toHaveLength(5)
  await runs.submitApprovalDecision({ approvalId: current.id, outcome: 'approved' }, caller)
  const assignments = async () => (await runs.listApprovals({ runId: current.runId }, caller)).approvals
  await expect.poll(assignments).toHaveLength(2)
  expect((await assignments()).map(a => [a.nodeId, a.status])).toEqual([
    ['manager', ApprovalStatus.PENDING], ['finance', ApprovalStatus.APPROVED],
  ])
  expect((await runs.listPendingApprovalRuns({ flowId }, caller)).runs).toHaveLength(5)
  await runs.cancelRun({ runId: current.runId }, caller)
  async function checkRoute(runId: string, destination: string): Promise<unknown> {
    const state = async () => (await runs.getRun({ runId }, caller)).state
    await expect.poll(async () => (await state())?.run?.status).toBe('succeeded')
    const nodes = (await state())?.nodes
    for (const edge of edges) {
      expect(nodes?.find(n => n.nodeId === edge.to)?.status).toBe(edge.to === destination ? 'succeeded' : 'skipped')
    }
    const output = await runs.getNodeData({ runId, nodeId: destination, side: DataSide.OUTPUT }, caller)
    return JSON.parse(output.itemsJson)
  }
  const db = process.env.E2E_POSTGRES
  if (!db || !/^[0-9a-f-]{36}$/.test(expire.runId)) throw Error('Missing isolated test database')
  // Advance only this request's deadline and scheduled wake-up.
  execFileSync('docker', ['exec', db, 'psql', '-U', 'wormation', '-v', 'ON_ERROR_STOP=1', '-c', `
    UPDATE run_approvals SET expires_at=now() WHERE run_id='${expire.runId}';
    UPDATE runs SET run_after=now() WHERE id='${expire.runId}';`])
  expect(await checkRoute(expire.runId, 'escalation')).toEqual([{ decision: { outcome: 'timeout', answers: {} }, items: [data] }])
  expect((await runs.listPendingApprovalRuns({ flowId }, caller)).runs).toHaveLength(3)
  for (const [task, outcome, destination, key, answer] of [
    [approve, 'approved', 'order', 'cost_center', '00023'], [reject, 'rejected', 'notify', 'reason', 'Over budget'],
  ] as const) {
    const frozen = await runs.getApprovalReview({ approvalId: task.id }, caller)
    expect(frozen.approval).toMatchObject({ flowVersion: 7n, publishedVersion: 8n })
    expect(frozen.outcomes.find(o => o.key === outcome)?.destinations.map(d => d.nodeId)).toEqual([destination])
    await expect(runs.submitApprovalDecision({ approvalId: task.id, outcome }, caller)).rejects.toThrow(/missing field/)
    await runs.submitApprovalDecision({ approvalId: task.id, outcome, answers: [{ key, value: { case: 'text', value: answer } }] }, caller)
    expect(await checkRoute(task.runId, destination)).toEqual([{ decision: { outcome, answers: { [key]: answer } }, items: [data] }])
    await expect(runs.submitApprovalDecision({ approvalId: task.id, outcome }, caller)).rejects.toThrow(/closed/)
  }
  await page.goto(`/approvals?run=${first.runId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const version = 'This request follows v7. New requests use v8.'
  await expect(page.getByText(version)).toBeVisible()
  await expect(page.getByText('Purchase request 7 / Manager review')).toBeVisible()
  await expect(page.getByText('Check SKU LAP-14-BLK for customer 000742.')).toBeVisible()
  await page.getByText('View execution', { exact: true }).click()
  const connections = page.getByRole('region', { name: 'Approval connections' })
  await expect(connections).toContainText('Return to buyer')
  await expect(connections).toContainText('Possible next steps · v7')
  await expect(connections).toContainText('New requests use v8.')
  await expect(connections).not.toContainText('Finance')
  await page.keyboard.press('Escape')
  await page.getByRole('link', { name: 'Back to Approvals' }).click()
  await expect(page.locator('#current-approval')).toBeFocused()
  await page.setViewportSize({ width: 390, height: 844 })
  const choose = page.getByRole('radio', { name: /Request changes/ })
  await choose.check()
  const reason = page.getByLabel('Reason (required)')
  await reason.fill('Discard me')
  await page.getByRole('radio', { name: /Reject/ }).check()
  await choose.check()
  await expect(reason).toHaveValue('')
  await reason.fill('Please attach the signed quote.')
  await page.getByLabel('Quote due by').fill('2026-12-18')
  await page.getByRole('button', { name: 'Review decision' }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog).toContainText(version)
  await expect(dialog).toContainText('Return to buyer')
  await expect(dialog).toContainText('Please attach the signed quote.')
  expect((await runs.getApprovalReview({ approvalId: first.id }, caller)).approval?.status).toBe(ApprovalStatus.PENDING)
  await dialog.getByRole('button', { name: 'Confirm Request changes' }).click()
  expect(await checkRoute(first.runId, 'buyer')).toEqual([{ decision: { outcome: 'request_changes', answers: {
    reason: 'Please attach the signed quote.', due_date: '2026-12-18',
  } }, items: [data] }])
  await expect(page.getByRole('tab', { name: 'Completed' })).toHaveAttribute('aria-selected', 'true')
  await page.goto(`/approvals?run=${expire.runId}&request=${expire.id}`)
  await expect(page.getByRole('tab', { name: 'Expired & cancelled' })).toHaveAttribute('aria-selected', 'true')
  await expect(page.getByRole('article').getByText('Timed out', { exact: true })).toBeVisible()
  await expect(page.getByRole('radio')).toHaveCount(0)
})

test('existing Approval preserves v1 until draft upgrade, then exposes context and timeout presets', async ({ baseURL, page }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Upgrade an approval',
    nodes: [{ id: 'start', type: 'trigger.start', pinDataJson: '{"main":[{"sku":"LAP-14-BLK","customerNumber":"000742"}]}' },
      { id: 'gate', type: 'core.approval', x: 220, configJson: JSON.stringify({
        approverEmail: account.email, prompt: 'Legacy approval', timeoutSeconds: 43200,
      }) }],
    edges: [{ from: 'start', to: 'gate' }],
  } }, caller)
  if (!flow) throw new Error('Missing approval fixture')
  const { runId } = await runs.startRun({ flowId: flow.id }, caller)
  await expect.poll(async () => (await runs.listApprovals({ runId }, caller)).approvals[0]?.behaviorVersion).toBe(1)
  const draft = { ...flow, nodes: flow.nodes.map(node => node.id === 'gate' ? {
    ...node, configJson: JSON.stringify({ approverEmail: account.email, prompt: 'Unsaved approval' }),
  } : node) }
  const unsaved = await runs.startRun({ flowId: flow.id, draft }, caller)
  await expect.poll(async () => (await runs.listApprovals({ runId: unsaved.runId }, caller)).approvals[0]?.unsavedDraft).toBe(true)
  await runs.cancelRun({ runId: unsaved.runId }, caller)
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('.vue-flow__node[data-id="gate"]').dblclick()
  await expect(page.getByLabel('Timeout preset')).toHaveValue('')
  await page.getByLabel('Timeout preset').selectOption({ label: 'Seven days' })
  await expect(page.locator('#gate-timeoutSeconds')).toHaveValue('604800')
  await page.getByRole('button', { name: 'Preview upgrade to v2' }).click()
  await page.getByRole('button', { name: 'Upgrade draft' }).click()
  const description = 'Check SKU {{ $json.sku }} for customer {{ $json.customerNumber }}.'
  await page.locator('fieldset.review').getByRole('button', { name: 'Expand expression and preview' }).first().click()
  const editor = page.getByRole('dialog', { name: 'Edit expression' })
  await editor.locator('.cm-content').fill(description)
  await expect(editor).toContainText('Check SKU LAP-14-BLK for customer 000742.')
  await editor.getByRole('button', { name: 'Apply expression' }).click()
  expect((await runs.listRuns({ flowId: flow.id }, caller)).runs).toHaveLength(2)
  await page.getByRole('button', { name: 'Add detail', exact: true }).click()
  await page.getByLabel('Detail label').fill('Customer')
  await page.getByRole('button', { name: 'Add decision', exact: true }).click()
  await page.getByText(/New decision ·/).click()
  await page.getByLabel('Decision label').fill('Return to buyer')
  await page.getByLabel('Output key').fill('send_back')
  await page.keyboard.press('Escape')
  await expect(async () => {
    const save = page.getByRole('button', { name: /^Save draft/ })
    if (await save.isEnabled()) await save.click()
    const node = (await flows.getFlow({ id: flow.id }, caller)).flow?.nodes.find(n => n.id === 'gate')
    expect(node?.behaviorVersion).toBe(2)
    expect(JSON.parse(node?.configJson ?? '{}')).toMatchObject({ timeoutSeconds: 604800, review: {
      description, details: [{ label: 'Customer' }], outcomes: expect.arrayContaining([expect.objectContaining({ key: 'send_back' })]),
    } })
  }).toPass({ timeout: 8000 })
  await expect(runs.startRun({ flowId: flow.id }, caller)).rejects.toThrow(/connect Approval output/)
  await page.goto(`/approvals?run=${runId}`)
  await page.getByRole('radio', { name: /Approve/ }).check()
  await page.getByRole('button', { name: 'Review decision' }).click()
  await page.getByRole('button', { name: 'Confirm Approve' }).click()
  await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
})
