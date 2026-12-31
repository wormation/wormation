import { execFileSync } from 'node:child_process'
import { Code, createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'

import { presets } from '../src/appearance/presets'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { ColorSchemeMode, SystemService } from '../src/gen/wormation/v1/system_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { grpcError } from './grpc'
import { createTestTransport } from './transport'

const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const api = 'http://127.0.0.1:18380'
const suffix = () => Math.random().toString(36).slice(2, 8)
type Step = { id: string; type: string; name?: string; config?: object; pin?: object }

const adult = { conditions: { conditions: [{ left: '{{ $json.age }}', operator: 'gte', right: '18' }] } }
const orders: Step[] = [
  { id: 'web', name: 'Order hook', type: 'trigger.webhook', config: {} },
  { id: 'label', name: 'Label', type: 'core.set', config: { assignments: [{ name: 'kind', value: 'order' }] } },
  { id: 'route', name: 'Route', type: 'core.if', config: adult },
  { id: 'fetch', name: 'Fetch', type: 'core.http', config: { url: 'http://127.0.0.1:18382/missing' } },
  { id: 'final', name: 'Final', type: 'core.noop' },
]
const orderWires = [['web', 'label'], ['label', 'route'], ['route', 'fetch', 'true'], ['fetch', 'final']]

async function connect(baseURL: string | undefined) {
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(admin)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const versions = createClient(VersionService, transport)
  async function save(steps: Step[], wires: string[][], dataPolicy = DataPolicy.FULL) {
    const { flow } = await flows.saveFlow({ flow: {
      name: `Debug ${suffix()}`, settings: { dataPolicy },
      nodes: steps.map(({ id, type, name, config, pin }, i) => ({
        id, type, name, x: 100 + i * 180, y: 120, behaviorVersion: type === 'trigger.webhook' ? 2 : undefined,
        configJson: JSON.stringify(type === 'trigger.webhook' ? { path: `debug-${suffix()}`, useRawData: true, ...config } : config ?? {}),
        pinDataJson: pin ? JSON.stringify(pin) : '',
      })),
      edges: wires.map(([from, to, fromPort = '']) => ({ from, to, fromPort })),
    } }, auth)
    if (!flow) throw new Error('Missing flow')
    return flow
  }
  const list = async (flowId: string) => (await runs.listRuns({ flowId }, auth)).runs
  async function finished(flowId: string, count: number) {
    await expect.poll(async () => (await list(flowId)).filter((run) => run.finishedAt).length).toBe(count)
    const [run] = await list(flowId)
    if (!run) throw new Error('Missing run')
    return run
  }
  async function send(flow: Awaited<ReturnType<typeof save>>, data: unknown) {
    const { path } = JSON.parse(flow.nodes[0]?.configJson ?? '{}')
    const before = (await list(flow.id)).length
    await fetch(`${api}/webhook/default/${path}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) })
    return finished(flow.id, before + 1)
  }
  /** Publishes the flow and sends one webhook request. */
  async function receive(flow: Awaited<ReturnType<typeof save>>, data: unknown) {
    const published = await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, auth)
    await versions.setFlowActive({ flowId: flow.id, enabled: true, expectedPublishedVersion: published.flow?.publishedVersion }, auth)
    return send(flow, data)
  }
  return { transport, auth, flows, runs, save, receive, send, list, finished }
}

async function signIn(page: Page, path: string, account = admin) {
  await page.goto(path)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByLabel('Password', { exact: true })).toHaveCount(0)
}

function editor(page: Page) {
  const node = (name: string) => page.locator('.rm-node').filter({ has: page.locator(`.name[title="${name}"]`) })
  const details = page.locator('aside').filter({ has: page.getByRole('tab', { name: 'Parameters' }) })
  let started = 0
  page.on('request', (request) => { if (request.url().endsWith('/StartRun')) started++ })
  return {
    node, details,
    bar: page.getByRole('region', { name: 'Debugging execution' }),
    input: page.getByRole('region', { name: 'Input', exact: true }),
    output: page.getByRole('tabpanel', { name: 'Output' }),
    pinned: (name: string) => node(name).getByRole('button', { name: 'Pinned', exact: true }),
    test: page.getByRole('button', { name: 'Test this node', exact: true }),
    execute: page.getByRole('button', { name: 'Execute', exact: true }),
    // The canvas can still be centering another node.
    open: (name: string) => expect(async () => {
      if (await page.getByRole('button', { name: 'Fit View' }).isVisible()) await page.getByRole('button', { name: 'Fit View' }).click()
      await node(name).locator('.node-tile').dblclick({ force: true, timeout: 1000 })
      await expect(details.locator('header strong')).toHaveText(name, { timeout: 500 })
    }).toPass(),
    started: () => started,
    async copy(index = 0) {
      await page.getByRole('button', { name: 'Executions', exact: true }).click()
      await page.getByRole('button', { name: /^Copy to canvas,/ }).nth(index).click()
    },
  }
}

test('copies a failed execution to the canvas, fixes it and tests the next node', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { auth, runs, save, receive, list, finished } = await connect(baseURL)
  const flow = await save(orders, orderWires)
  const source = await receive(flow, { age: 30, id: 7 })
  expect(source.status).toBe('failed')
  await signIn(page, `/executions?flow=${flow.id}`)
  const ui = editor(page)
  await page.getByRole('link', { name: /^Copy to canvas: / }).first().click()

  // The failed node opens with its error and input. Nothing was started.
  await expect(ui.bar).toContainText('Order hook')
  await expect(ui.bar.getByTestId('status')).toContainText('failed')
  await expect(ui.details.getByText('Node failed')).toBeVisible()
  await expect(ui.input).toContainText('Execution ·')
  await expect(ui.input).toContainText('Webhook')
  await expect(ui.input.getByTitle('Insert, drag or copy $json.kind', { exact: true })).toBeVisible()
  await expect(ui.pinned('Order hook')).toBeVisible()
  await expect(page.locator('.pin')).toHaveCount(1)
  await expect(ui.node('Label').getByRole('img', { name: 'succeeded' })).toBeVisible()
  await expect(ui.node('Label').locator('.node-tile')).toHaveCSS('border-style', 'dashed')
  await expect(page).toHaveURL(new RegExp(`debugExecution=${source.id}`))

  // Every node has its data without running anything.
  for (const name of ['Label', 'Route', 'Fetch', 'Order hook', 'Label']) {
    await ui.open(name)
    await page.getByRole('tab', { name: 'Output', exact: true }).click()
    if (name !== 'Fetch') await expect(ui.output.getByRole('cell', { name: '30', exact: true })).toBeVisible()
    if (!['Order hook', 'Fetch'].includes(name)) {
      await page.getByRole('tab', { name: 'Parameters' }).click()
      await expect(ui.input.getByTitle('Insert, drag or copy $json.age', { exact: true })).toBeVisible()
    }
  }
  await ui.open('Final')
  await expect(ui.input).toContainText('No input data yet.')
  expect(ui.started()).toBe(0)
  expect(await list(flow.id)).toHaveLength(1)

  // Fix and test the failed node behind the pinned trigger, then its successor.
  await ui.open('Fetch')
  await page.getByLabel('URL', { exact: true }).fill('http://127.0.0.1:18382/items')
  await ui.test.click()
  await expect(page.getByRole('tab', { name: 'Output', exact: true })).toHaveAttribute('aria-selected', 'true')
  await expect(ui.output).toContainText('Test ·')
  const fixed = await finished(flow.id, 2)
  await page.getByRole('radio', { name: 'Original' }).or(page.getByRole('button', { name: 'Original' })).click()
  await expect(ui.output).toContainText('Execution ·')
  await ui.open('Final')
  await expect(ui.input).toContainText('Test ·')
  await ui.test.click()
  const next = await finished(flow.id, 3)
  for (const [run, id] of [[fixed, 'fetch'], [next, 'final']] as const) {
    const state = (await runs.getRun({ runId: run.id }, auth)).state
    expect(state?.run?.status).toBe('succeeded')
    expect(state?.nodes.filter(({ reusedFrom }) => !reusedFrom).map(({ nodeId }) => nodeId)).toEqual([id])
  }

  // Changing a step before it makes the data outdated.
  await ui.open('Label')
  await page.getByRole('button', { name: 'Remove' }).or(page.getByRole('button', { name: /^Remove (field|assignment)/ })).first().click()
  await ui.open('Fetch')
  await expect(ui.input).toContainText('Outdated')
  await expect(ui.input.getByTitle('Insert, drag or copy $json.age', { exact: true })).toBeVisible()
  await expect(ui.test).toBeDisabled()
  await expect(ui.details).toContainText('Use Refresh input to test this node.')
  await expect(ui.bar).toContainText('changed or removed since')
})

test('Execute replays the event until the pinned trigger changes', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { auth, runs, save, receive, finished } = await connect(baseURL)
  const steps: Step[] = [
    { id: 'web', name: 'Hook', type: 'trigger.webhook', config: {} },
    { id: 'other', name: 'Other start', type: 'trigger.start' },
    { id: 'event', name: 'Event', type: 'core.set', config: { assignments: [{ name: 'method', value: '{{ $run.input.method }}' }] } },
  ]
  const flow = await save(steps, [['web', 'event'], ['other', 'event']])
  const source = await receive(flow, [{ id: 1 }, { id: 2 }])
  await signIn(page, `/flows/${flow.id}`)
  const ui = editor(page)
  await ui.copy()
  // A successful execution opens on its trigger's recorded input.
  await expect(page.getByRole('tabpanel', { name: 'Input' })).toContainText('Trigger input (2 items)')
  await expect(ui.pinned('Hook')).toBeVisible()
  await expect(ui.pinned('Other start')).toHaveCount(0)
  await expect(ui.bar).toContainText('Execute uses this execution’s event')
  const output = async (runId: string, nodeId: string) =>
    JSON.parse((await runs.getNodeData({ runId, nodeId, side: DataSide.OUTPUT }, auth)).itemsJson)

  await ui.execute.click()
  const replay = await finished(flow.id, 2)
  expect(await output(replay.id, 'event')).toEqual([{ id: 1, method: 'POST' }, { id: 2, method: 'POST' }])
  const states = (await runs.getRun({ runId: replay.id }, auth)).state?.nodes
  expect(states?.find(({ nodeId }) => nodeId === 'web')?.reusedFrom).toBe(source.id)

  // An environment change is refused with a way out, never silently replaced.
  await page.route('**/wormation.v1.RunService/StartRun', (route) =>
    grpcError(route, Code.FailedPrecondition, 'the execution environment changed'), { times: 1 })
  await ui.execute.click()
  const offer = page.getByRole('alertdialog', { name: 'Could not reuse the original event' })
  await expect(offer).toContainText('The execution environment changed.')
  await offer.getByRole('button', { name: 'Run with pinned data only' }).click()
  const pinnedOnly = await finished(flow.id, 3)
  expect((await runs.getRun({ runId: pinnedOnly.id }, auth)).state?.run?.triggerNodeId).toBe('web')
  expect(await output(pinnedOnly.id, 'event')).toHaveLength(2)

  // Reload keeps the session and the saved pin still counts as unchanged.
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await expect(ui.bar).toContainText('Execute uses this execution’s event')
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()

  // Editing the pin switches $run.input to the editor's input.
  await ui.pinned('Hook').click()
  await page.getByRole('button', { name: 'More pin actions' }).click()
  await page.getByRole('menuitem', { name: 'Edit pinned data' }).click()
  const dialog = page.getByRole('dialog', { name: /Edit pinned data/ })
  await dialog.getByRole('textbox').fill('[{"id":3}]')
  await dialog.getByRole('button', { name: 'Save pinned data' }).click()
  await expect(ui.bar).toContainText('takes $run.input from Run input')
  await ui.execute.click()
  const edited = await finished(flow.id, 4)
  expect((await output(edited.id, 'event')).map(({ id }: { id: number }) => id)).toEqual([3])

  await ui.bar.getByRole('button', { name: 'Exit debugging' }).click()
  await expect(ui.bar).toHaveCount(0)
  await expect(page).not.toHaveURL(/debugExecution/)
  await expect(ui.pinned('Hook')).toBeVisible()
  await page.getByRole('button', { name: 'Unpin trigger' }).click()
  await expect(ui.pinned('Hook')).toHaveCount(0)
})

test('asks before replacing pins and restores them with one undo', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { save, receive, send, flows, auth, runs, list } = await connect(baseURL)
  const flow = await save(orders, orderWires)
  await receive(flow, { age: 30, id: 1 })
  await send(flow, { age: 40, id: 2 })
  const { flow: stored } = await flows.getFlow({ id: flow.id }, auth)
  if (!stored) throw new Error('Missing flow')
  for (const node of stored.nodes) if (['web', 'label', 'route'].includes(node.id)) node.pinDataJson = JSON.stringify(node.id === 'route' ? { true: [{ old: 1 }] } : { main: [{ old: 1 }] })
  await flows.saveFlow({ flow: stored, expectedDraftVersion: stored.draftVersion }, auth)
  await signIn(page, `/flows/${flow.id}`)
  const ui = editor(page)
  await expect(page.locator('.pin')).toHaveCount(3)
  const ask = page.getByRole('alertdialog', { name: 'Unpin existing data?' })

  // A failed load removes nothing.
  await page.route('**/wormation.v1.RunService/GetNodePin', (route) => route.abort())
  await ui.copy()
  await expect(page.getByRole('heading', { name: 'Could not copy the execution' })).toBeVisible()
  await expect(page.locator('.pin')).toHaveCount(3)
  await page.unroute('**/wormation.v1.RunService/GetNodePin')

  await ui.copy()
  await expect(ask).toContainText('Order hook, Label, Route')
  await ask.getByRole('button', { name: 'Cancel' }).click()
  await expect(ui.bar).toHaveCount(0)
  await expect(page.locator('.pin')).toHaveCount(3)
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()

  await ui.copy()
  await ask.getByRole('button', { name: 'Unpin and copy' }).click()
  await expect(ui.bar).toBeVisible()
  await expect(page.locator('.pin')).toHaveCount(1)
  await expect(ui.pinned('Order hook')).toBeVisible()
  // Another execution replaces the session's own pin without asking.
  await ui.copy(1)
  await ui.open('Order hook')
  await page.getByRole('tab', { name: 'Output', exact: true }).click()
  await expect(ui.output.getByRole('cell', { name: '30', exact: true })).toBeVisible()
  await expect(ask).toHaveCount(0)
  await expect(page.locator('.pin')).toHaveCount(1)
  const undo = page.getByRole('group', { name: 'Canvas history' }).getByRole('button', { name: 'Undo' })
  await undo.click()
  await expect(page.locator('.pin')).toHaveCount(1)
  await undo.click()
  await expect(page.locator('.pin')).toHaveCount(3)

  // Deleting the source ends the session.
  await page.getByRole('button', { name: 'Executions', exact: true }).click()
  const drawer = page.getByRole('dialog', { name: 'Executions' })
  const ended = page.getByText('The debugged execution was deleted.').waitFor()
  // The open drawer hides the page behind it from the accessibility tree.
  while (await page.locator('section[aria-label="Debugging execution"]').count()) {
    await drawer.getByRole('button', { name: 'Delete execution' }).first().click()
    const remaining = (await runs.listRuns({ flowId: flow.id }, auth)).runs.length
    await page.getByRole('alertdialog').getByRole('button', { name: 'Delete execution' }).click()
    await expect.poll(async () => (await list(flow.id)).length).toBe(remaining - 1)
    await expect(page.getByRole('alertdialog')).toHaveCount(0)
    await page.waitForTimeout(300)
  }
  await ended
  await expect(page).not.toHaveURL(/debugExecution/)
})

test('explains triggers that cannot be pinned and executions without data', async ({ page, baseURL }) => {
  test.setTimeout(120_000)
  const { auth, flows, runs, save, receive, finished } = await connect(baseURL)
  const steps: Step[] = [
    { id: 'web', name: 'Hook', type: 'trigger.webhook', config: {} }, { id: 'next', name: 'Next', type: 'core.noop' },
  ]
  // More than 1 MiB is replayed from the execution instead of being cut.
  const large = await save(steps, [['web', 'next']])
  await receive(large, Array.from({ length: 600 }, (_, id) => ({ id, text: 'x'.repeat(2000) })))
  await signIn(page, `/flows/${large.id}`)
  const ui = editor(page)
  await ui.copy()
  await expect(ui.bar).toContainText('Recorded data, not pinned')
  await expect(page.locator('.pin')).toHaveCount(0)
  await ui.execute.click()
  const replay = await finished(large.id, 2)
  expect((await runs.getRun({ runId: replay.id }, auth)).state?.nodes.find(({ nodeId }) => nodeId === 'next')?.itemCounts.main).toBe(600n)

  // Run-owned files stay with their execution.
  const files = await save(steps, [['web', 'next']])
  await receive(files, [{ file: { binary: { id: '3da63be4-a867-4e27-a2d5-0aca3a7e0574', size: 2 } } }])
  await page.goto(`/flows/${files.id}`)
  await ui.copy()
  await expect(ui.bar).toContainText('files of the original execution')
  await ui.open('Next')
  await expect(ui.input).toContainText('Execution ·')
  await ui.test.click()
  await expect(ui.details).toContainText('binary file references')

  // A replaced trigger still allows inspection.
  const { flow: stored } = await flows.getFlow({ id: files.id }, auth)
  if (!stored?.nodes[0]) throw new Error('Missing flow')
  stored.nodes[0].type = 'trigger.start'
  stored.nodes[0].behaviorVersion = undefined
  stored.nodes[0].configJson = ''
  await flows.saveFlow({ flow: stored, expectedDraftVersion: stored.draftVersion }, auth)
  await page.goto(`/flows/${files.id}`)
  await ui.copy()
  await expect(ui.bar).toContainText('The trigger was replaced')
  await expect(ui.node('Hook')).toContainText('Not in this execution')
  await ui.open('Next')
  await expect(ui.input).toContainText('Outdated')

  // Discarded data never starts a session.
  const discarded = await save(steps, [['web', 'next']], DataPolicy.NONE)
  const run = await receive(discarded, { id: 1 })
  expect(run.dataDiscarded).toBe(true)
  await page.goto(`/flows/${discarded.id}?debugExecution=${run.id}`)
  const kept = page.getByRole('alertdialog', { name: 'This execution kept no data' })
  await kept.getByRole('button', { name: 'Open read-only' }).click()
  await expect(page.getByText('Viewing a past execution (read-only).')).toBeVisible()
  await expect(ui.bar).toHaveCount(0)
  await expect(page).not.toHaveURL(/debugExecution/)
})

test('shows recent data in the ordinary editor and keeps it between nodes', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { save, receive } = await connect(baseURL)
  const flow = await save(orders, orderWires)
  await signIn(page, `/flows/${flow.id}`)
  const ui = editor(page)
  // Without data, loading input is the main action and nothing runs by itself.
  await ui.open('Label')
  await expect(ui.input).toContainText('No input data yet.')
  await expect(ui.input.getByRole('button', { name: 'Load input', exact: true })).toBeVisible()
  await page.getByRole('tab', { name: 'Output', exact: true }).click()
  await expect(ui.output).toContainText('No output yet.')
  expect(ui.started()).toBe(0)

  await receive(flow, { age: 21 })
  await page.reload()
  await ui.open('Route')
  await expect(ui.input).toContainText('Execution ·')
  await expect(ui.input.getByTitle('Insert, drag or copy $json.age', { exact: true })).toBeVisible()
  await expect(ui.bar).toHaveCount(0)
  await expect(page.locator('.rm-node.recorded')).toHaveCount(0)
  await ui.test.click()
  await expect(ui.output).toContainText('Test ·')
  await ui.open('Label')
  await ui.open('Route')
  await page.getByRole('tab', { name: 'Output', exact: true }).click()
  await expect(ui.output).toContainText('Test ·')
  expect(ui.started()).toBe(1)
})

test('never combines inputs from different runs', async ({ page, baseURL }) => {
  const { save } = await connect(baseURL)
  const flow = await save([
    { id: 'start', name: 'Begin', type: 'trigger.start' },
    { id: 'left', name: 'Left', type: 'core.noop' }, { id: 'right', name: 'Right', type: 'core.noop' },
    { id: 'merge', name: 'Join', type: 'core.merge', config: { mode: 'append' } },
  ], [['start', 'left'], ['start', 'right']])
  await signIn(page, `/flows/${flow.id}`)
  const ui = editor(page)
  for (const name of ['Left', 'Right']) {
    await ui.open(name)
    await ui.input.getByRole('button', { name: /^(Load|Refresh) input$/ }).click()
    await expect(ui.test).toBeEnabled()
    await ui.test.click()
    await expect(ui.output).toContainText('Test ·')
  }
  await ui.open('Join')
  await expect(page.getByRole('tab', { name: 'Input' })).toBeVisible()
  await page.getByRole('tab', { name: 'Output', exact: true }).click()
  await expect(ui.output).toContainText('No output yet.')
})

test('pins every port with one toggle and lists pinned nodes near Execute', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { auth, runs, save, receive, finished } = await connect(baseURL)
  const flow = await save([
    ...orders.slice(0, 3), { id: 'yes', name: 'Adults', type: 'core.noop' }, { id: 'later', name: 'Later', type: 'core.noop' },
  ], [['web', 'label'], ['label', 'route'], ['route', 'yes', 'true'], ['yes', 'later']])
  await receive(flow, [{ age: 30 }, { age: 10 }])
  await signIn(page, `/flows/${flow.id}`)
  const ui = editor(page)
  await ui.copy()
  await expect(ui.bar).toBeVisible()
  await ui.open('Route')
  await page.getByRole('tab', { name: 'Output', exact: true }).click()
  // Renaming another node while the capture runs does not stop it.
  await page.route('**/wormation.v1.RunService/GetNodePin', async (route) => { await new Promise((resolve) => setTimeout(resolve, 400)); await route.continue() })
  await ui.output.getByRole('button', { name: 'Pin output' }).click()
  await page.getByLabel('Flow name').fill('Edited during capture')
  await expect(page.getByText('Pinned Route')).toBeVisible()
  await expect(page.getByText('These items come from an automatic execution.', { exact: false })).toBeVisible()
  await page.unroute('**/wormation.v1.RunService/GetNodePin')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await ui.pinned('Route').click()
  await expect(ui.output.getByRole('cell', { name: '30', exact: true })).toBeVisible()
  await ui.output.getByRole('combobox', { name: 'Output port' }).click()
  await page.getByRole('option', { name: /^false \(1 items\)/ }).click()
  await expect(ui.output.getByRole('cell', { name: '10', exact: true })).toBeVisible()
  await expect(ui.details).toContainText('Unpin to test this node.')

  // A direct successor uses the pin. A later step uses the session behind both pins.
  for (const [name, id] of [['Adults', 'yes'], ['Later', 'later']] as const) {
    await ui.open(name)
    await expect(ui.test).toBeEnabled()
    const before = (await runs.listRuns({ flowId: flow.id }, auth)).runs.length
    await ui.test.click()
    const run = await finished(flow.id, before + 1)
    expect((await runs.getRun({ runId: run.id }, auth)).state?.nodes.find(({ nodeId }) => nodeId === id)?.itemCounts.main).toBe(1n)
  }

  const list = page.getByRole('button', { name: '2 pinned' })
  await list.click()
  await expect(page.getByText('Manual runs use pinned data on 2 nodes.')).toBeVisible()
  await page.getByRole('button', { name: 'Unpin Route' }).click()
  await expect(ui.pinned('Route')).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo', exact: true }).first().click()
  await expect(ui.pinned('Route')).toHaveCount(1)
  await list.click()
  await page.getByRole('button', { name: 'Unpin all' }).click()
  await expect(page.locator('.pin')).toHaveCount(0)

  // Production ignores pins, and one port can be pinned from the menu.
  await ui.open('Route')
  await page.getByRole('tab', { name: 'Output', exact: true }).click()
  await page.getByRole('button', { name: 'More pin actions' }).click()
  await expect(page.getByRole('menuitem', { name: /^Pin only true/ })).toContainText('false will return no items.')
  await page.getByRole('menuitem', { name: /^Pin only true/ }).click()
  await expect(ui.pinned('Route')).toBeVisible()
})

test('works by keyboard, on small screens and in every theme', async ({ page, baseURL }) => {
  test.setTimeout(90_000)
  const { transport, auth, save, receive } = await connect(baseURL)
  const flow = await save(orders, orderWires)
  await receive(flow, { age: 30 })
  const system = createClient(SystemService, transport)
  const { scheme } = await system.createCustomColorScheme({
    name: `Debug ${suffix()}`, mode: ColorSchemeMode.DARK, tokens: { ...presets['default-dark'], ring: '#ffac61' },
  }, auth)
  if (!scheme) throw new Error('Missing scheme')
  try {
    await signIn(page, `/flows/${flow.id}`)
    const ui = editor(page)
    for (const [theme, size] of [
      ['light', { width: 375, height: 667 }], ['dark', { width: 640, height: 360 }], ['custom', { width: 1280, height: 720 }],
    ] as const) {
      await page.setViewportSize(size)
      await page.emulateMedia({ colorScheme: theme === 'light' ? 'light' : 'dark' })
      if (theme === 'custom') await page.evaluate((id) => localStorage.setItem('rustmation.appearance', JSON.stringify({ mode: 'dark', darkScheme: `custom-${id}` })), scheme.id)
      await page.goto(`/flows/${flow.id}`)
      await expect(page.getByLabel('Flow name')).not.toHaveValue('')
      await page.getByRole('button', { name: 'Executions', exact: true }).press('Enter')
      await page.getByRole('button', { name: /^Copy to canvas,/ }).first().press('Enter')
      await expect(ui.input).toBeVisible()
      await page.getByRole('tab', { name: 'Output', exact: true }).press('Enter')
      // On compact screens the inspector is modal. Return to the canvas
      // before addressing the session bar or a pin on another node.
      await ui.details.locator('[data-close-details]').press('Enter')
      await expect(ui.bar).toBeVisible()
      expect(await ui.bar.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true)
      await ui.pinned('Order hook').press('Enter')
      const toggle = ui.output.locator('[data-pin-toggle]')
      await expect(toggle).toHaveText('Pinned')
      await toggle.focus()
      await expect(toggle).toBeFocused()
      expect(await toggle.evaluate((element) => getComputedStyle(element).boxShadow)).not.toBe('none')
      await page.keyboard.press('Space')
      await ui.details.locator('[data-close-details]').press('Enter')
      await expect(ui.pinned('Order hook')).toHaveCount(0)
      await ui.bar.getByRole('button', { name: 'Exit debugging' }).press('Enter')
      await expect(ui.bar).toHaveCount(0)
    }
  } finally {
    await system.deleteCustomColorScheme({ id: scheme.id }, auth)
  }
})

test('keeps today’s permissions and tenant boundaries', async ({ browser, baseURL }) => {
  test.setTimeout(90_000)
  const { transport, auth, save, receive } = await connect(baseURL)
  const flow = await save(orders, orderWires)
  const run = await receive(flow, { age: 30 })
  const other = await save(orders, orderWires)
  const team = createClient(TeamService, transport)
  for (const role of ['viewer', 'operator', 'editor']) {
    const account = { email: `debug-${role}-${suffix()}@example.test`, password: 'debug-smoke-password' }
    const { token } = await team.invite({ email: account.email, role }, auth)
    await team.redeemInvitation({ token, displayName: role, password: account.password })
    const page = await browser.newPage({ baseURL })
    const ui = editor(page)
    await signIn(page, `/flows/${flow.id}?debugExecution=${run.id}`, account)
    if (role === 'editor') await expect(ui.bar).toBeVisible()
    else {
      await expect(page.getByLabel('Flow name')).toHaveValue(flow.name)
      await expect(page).not.toHaveURL(/debugExecution/)
      await expect(ui.bar).toHaveCount(0)
    }
    if (role === 'editor') {
      // Another flow's run and an unknown run do not attach.
      for (const id of [run.id, '3da63be4-a867-4e27-a2d5-0aca3a7e0574']) {
        await page.goto(`/flows/${other.id}?debugExecution=${id}`)
        await expect(page).not.toHaveURL(/debugExecution/)
        await expect(ui.bar).toHaveCount(0)
      }
    }
    await page.close()
  }
})

test('reads no items to start a session and one page per pane', async ({ page, baseURL }) => {
  test.setTimeout(120_000)
  const { save, receive } = await connect(baseURL)
  const container = process.env.E2E_POSTGRES
  if (!container) throw new Error('Missing database container')
  const flow = await save([
    { id: 'web', name: 'Hook', type: 'trigger.webhook', config: {} },
    ...['One', 'Two', 'Three', 'Four'].map((name) => ({ id: name.toLowerCase(), name, type: 'core.noop' })),
  ], [['web', 'one'], ['one', 'two'], ['two', 'three'], ['three', 'four']])
  const run = await receive(flow, { id: 1 })
  // Give every node 100,000 items, like the editor-page benchmark.
  execFileSync('docker', ['exec', container, 'psql', '-U', 'wormation', '-v', 'ON_ERROR_STOP=1', '-c',
    `WITH big AS (SELECT jsonb_agg(jsonb_build_object('id', i, 'text', repeat('x', 40))) items FROM generate_series(1, 100000) i)
     UPDATE node_run_outputs SET items = big.items, item_count = 100000 FROM big WHERE run_id = '${run.id}'`, '-c',
    `UPDATE node_runs SET item_counts = '{"main": 100000}' WHERE run_id = '${run.id}'`])
  await signIn(page, `/flows/${flow.id}`)
  const ui = editor(page)
  const calls: string[] = []
  page.on('request', (request) => { if (request.url().includes('.RunService/')) calls.push(request.url().split('/').at(-1) ?? '') })
  await ui.copy()
  await expect(ui.bar).toContainText('Recorded data, not pinned')
  await page.keyboard.press('Escape')
  const times: number[] = []
  const switchTo = async (name: string) => {
    calls.length = 0
    const response = page.waitForResponse('**/GetNodeData')
    await ui.open(name)
    const request = (await response).request()
    await expect(ui.input.getByTitle('Insert, drag or copy $json.id', { exact: true })).toBeVisible()
    times.push(request.timing().responseEnd)
    expect(calls.filter((call) => call === 'GetNodeData')).toHaveLength(1)
  }
  const heap = async () => {
    const session = await page.context().newCDPSession(page)
    await session.send('HeapProfiler.collectGarbage')
    const { usedSize } = await session.send('Runtime.getHeapUsage')
    await session.detach()
    return usedSize
  }
  for (const name of ['One', 'Two', 'Three', 'Four']) await switchTo(name)
  const before = await heap()
  for (let i = 0; i < 5; i++) for (const name of ['One', 'Two', 'Three', 'Four']) await switchTo(name)
  expect(await heap() - before).toBeLessThan(5_000_000)
  times.sort((a, b) => a - b)
  const p95 = times[Math.floor(times.length * 0.95)] ?? Infinity
  console.log(`node switch: p50 ${times[Math.floor(times.length / 2)]?.toFixed(0)} ms, p95 ${p95.toFixed(0)} ms over ${times.length} pages of 100,000 items`)
  expect(p95).toBeLessThan(200)
})
