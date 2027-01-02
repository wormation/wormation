import { create } from '@bufbuild/protobuf'
import { createClient } from '@connectrpc/connect'
import { chooseFlowAction, enableAutosave } from './flowActions'
import { createTestTransport } from './transport'
import { mcpClient } from './mcpClient'
import { expect, test, type Locator, type Page } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService, NodeDescriptionSchema } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'

const canvas = (page: Page) => page.getByRole('region', { name: 'Flow canvas' })
const node = (page: Page, id: string) => page.locator(`.vue-flow__node[data-id="${id}"]`)
const selected = (page: Page) => page.locator('.vue-flow__node.selected')
const transform = (element: Locator) => element.evaluate(el => getComputedStyle(el).transform)
const viewport = (page: Page) => transform(page.locator('.vue-flow__viewport'))
// Draft coordinates are integer flow units, independent of the viewport.
const positions = (page: Page) => page.locator('.vue-flow__node').evaluateAll(nodes =>
  nodes.map(el => {
    const matrix = new DOMMatrix(getComputedStyle(el).transform)
    return [Math.round(matrix.e), Math.round(matrix.f)]
  }))

async function box(element: Locator) {
  const bounds = await element.boundingBox()
  if (!bounds) throw new Error('Missing canvas element')
  return bounds
}

const normalize = { keepOnlySet: true, assignments: [{ name: 'order', value: 'Order {{ $json.id }}' }] }
const saveOrder = { keepOnlySet: true, assignments: [{ name: 'saved', value: '{{ $json.order }}' }] }
async function open(page: Page, baseUrl: string | undefined, role?: 'editor' | 'viewer', sample?: 'orders' | 'pinned' | 'split' | 'schedule' | 'documented') {
  if (!baseUrl) throw new Error('Missing base URL')
  const orders = sample === 'orders'
  const split = sample === 'split' || sample === 'schedule'
  const transport = createTestTransport(baseUrl)
  const password = 'browser-smoke-password'
  let email = 'smoke@example.test'
  const { token } = await createClient(AuthService, transport).login({ email, password })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const { flow } = await createClient(FlowService, transport).saveFlow({
    flow: {
      name: `Canvas ${crypto.randomUUID()}`,
      nodes: [
        sample === 'schedule' ? { id: 'start', type: 'trigger.cron', configJson: '{"expression":"0 9 * * *"}' }
          : { id: 'start', type: 'trigger.start', description: sample === 'documented'
            ? { text: `**Start here**\n\n${'Details '.repeat(200)}`, display: 'icon' } : undefined },
        orders ? { id: 'a', name: 'Normalize order', type: 'core.set', configJson: JSON.stringify(normalize), x: 250 }
          : { id: 'a', name: sample === 'schedule' ? 'Price' : '', type: 'core.noop', x: 250, pinDataJson: sample === 'pinned' ? '{"main":[{"id":99}]}' : '' },
        orders ? { id: 'b', type: 'core.set', configJson: JSON.stringify(saveOrder), x: 500 }
          : { id: 'b', name: sample === 'schedule' ? 'Shipping' : '', type: 'core.noop', x: split ? 250 : 500, y: split ? 200 : 0 },
        { id: 'note', type: 'core.note', y: 240 },
      ],
      edges: [{ from: 'start', to: 'a' }, { from: split ? 'start' : 'a', to: 'b' }],
    },
  }, caller)
  if (!flow) throw new Error('Missing test flow')
  if (orders || sample === 'schedule') await createClient(VersionService, transport).publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
  if (role) {
    const team = createClient(TeamService, transport)
    email = `canvas-${crypto.randomUUID()}@example.test`
    const invitation = await team.invite({ email, role }, caller)
    await team.redeemInvitation({ token: invitation.token, displayName: role, password })
  }
  // WebKit requires HTTPS even on loopback for the __Host- session cookies.
  let origin = baseUrl
  if (page.context().browser()?.browserType().name() === 'webkit') {
    origin = 'https://canvas.test'
    await page.route(`${origin}/**`, async route => {
      const url = route.request().url().replace(origin, baseUrl)
      await route.fulfill({ response: await route.fetch({ url }) })
    })
  }
  await page.goto(`${origin}/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(node(page, 'b')).toBeInViewport()
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
  return { flow, caller, transport }
}

async function drag(page: Page, from: { x: number; y: number }, to: { x: number; y: number }, shift = false) {
  if (shift) await page.keyboard.down('Shift')
  await page.mouse.move(from.x, from.y)
  await page.mouse.down()
  await page.mouse.move(to.x, to.y, { steps: 8 })
  await page.mouse.up()
  if (shift) await page.keyboard.up('Shift')
}

test.describe('node descriptions on touch screens', () => {
  test.use({ hasTouch: true, colorScheme: 'dark', viewport: { width: 390, height: 844 } })
  test('a viewer can read long text without editing', async ({ page, baseURL }) => {
    await open(page, baseURL, 'viewer', 'documented')
    const start = node(page, 'start')
    await start.getByRole('button', { name: /Show description for/ }).tap()
    const popover = page.getByRole('dialog', { name: 'Show description for Start', exact: true })
    await expect(popover).toContainText('Start here')
    await expect(popover).toBeInViewport({ ratio: 0.99 })
    await page.keyboard.press('Escape')
    await start.dblclick()
    await page.getByRole('tab', { name: 'Description', exact: true }).tap()
    await expect(page.getByRole('radio', { name: 'Info icon' })).toBeDisabled()
    await expect(page.getByRole('radio', { name: 'Info icon' })).toBeChecked()
    await expect(page.getByRole('toolbar', { name: 'Format description' })).toHaveCount(0)
  })
})

test('node descriptions round-trip through MCP without changing execution', async ({ page, baseURL }) => {
  const { flow, caller, transport } = await open(page, baseURL, undefined, 'orders')
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  async function execute() {
    const { flow: draft } = await flows.getFlow({ id: flow.id }, caller)
    const { runId } = await runs.startRun({ flowId: flow.id, draft, inputJson: '{"id":"123"}' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    const { state } = await runs.getRun({ runId }, caller)
    const output = await runs.getNodeData({ runId, nodeId: 'b', side: DataSide.OUTPUT }, caller)
    return {
      order: state?.nodes.filter(n => n.status === 'succeeded').sort((a, b) => a.startedAt.localeCompare(b.startedAt)).map(n => n.nodeId),
      items: output.itemsJson,
    }
  }
  const before = await execute()
  const client = async (scopes: string[]) => {
    const api = await createClient(AuthService, transport).issueApiToken({ name: `Describe ${crypto.randomUUID()}`, scopes }, caller)
    return mcpClient('http://127.0.0.1:18380/mcp', api.token)
  }
  const read = await client(['flows:read'])
  const write = await client(['flows:read', 'flows:write'])
  const version = Number(flow.draftVersion)
  const request = {
    id: flow.id, expected_draft_version: version,
    operations: [{ op: 'set_node_description', node: 'a', text: "  {{ $('a') }}  " }],
  }
  expect((await read('patch_flow', request)).isError).toBeTruthy()
  expect((await write('patch_flow', request)).isError).toBeFalsy()
  expect((await write('patch_flow', request)).isError).toBeTruthy()
  const pageOfNodes = await read('get_flow', { id: flow.id, node_offset: 1, limit: 1 })
  expect(pageOfNodes.structuredContent).toMatchObject({
    nodes: [{ id: 'a', description: { text: request.operations[0].text, display: 'hidden' } }],
  })
  expect(await execute()).toEqual(before)
  expect((await write('patch_flow', { ...request, expected_draft_version: version + 1,
    operations: [{ ...request.operations[0], text: '' }] })).isError).toBeFalsy()
  const saved = (await flows.getFlow({ id: flow.id }, caller)).flow
  expect(saved?.nodes.find(n => n.id === 'a')?.description).toBeUndefined()
})

test('node descriptions compare display-only conflicts without showing the body', async ({ page, baseURL, context }) => {
  const { flow, caller, transport } = await open(page, baseURL)
  const flows = createClient(FlowService, transport)
  const text = 'Do not show this in comparisons'
  const { flow: documented } = await flows.saveFlow({
    flow: { ...flow, nodes: flow.nodes.map(n => n.id === 'start' ? { ...n, description: create(NodeDescriptionSchema, { text }) } : n) },
    supportsNodeDescriptions: true, expectedDraftVersion: flow.draftVersion,
  }, caller)
  if (!documented) throw new Error('Missing documented draft')
  await page.reload()
  const peer = await context.newPage()
  await peer.goto(page.url())
  for (const [tab, mode] of [[page, 'On hover'], [peer, 'Info icon']] as const) {
    await node(tab, 'start').dblclick()
    await tab.getByRole('tab', { name: 'Description', exact: true }).click()
    await tab.getByRole('radio', { name: mode }).check()
  }
  await page.getByRole('button', { name: /^Save draft/ }).click()
  await peer.getByRole('button', { name: 'Compare', exact: true }).click()
  const dialog = peer.getByRole('dialog')
  await expect(dialog.getByRole('listitem')).toHaveText(['Node start: description differs'])
  await expect(dialog).not.toContainText(text)
  await peer.getByText('Keep editing', { exact: true }).click()
  await expect(peer.getByRole('radio', { name: 'Info icon' })).toBeChecked()
})

test('node descriptions autosave, appear in publication review and follow the displayed run', async ({ page, baseURL }) => {
  const { flow, caller, transport } = await open(page, baseURL, undefined, 'orders')
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const text = 'Review the invoice date'
  const step = node(page, 'b')
  await enableAutosave(page)
  await step.dblclick()
  await page.getByRole('tab', { name: 'Description', exact: true }).click()
  await page.getByLabel('Description rich text').fill(text)
  await page.getByRole('radio', { name: 'Attached sticky note' }).check()
  await page.locator('[data-close-details]').click()
  const getDraft = async () => (await flows.getFlow({ id: flow.id }, caller)).flow
  await expect.poll(async () => (await getDraft())?.nodes[2].description?.display, { timeout: 10000 }).toBe('sticky')
  await page.getByRole('button', { name: 'Publish', exact: true }).click()
  const review = page.getByRole('dialog', { name: /^Publish version/ })
  await expect(review.locator('dt').filter({ hasText: /^description$/ })).toHaveCount(1)
  await expect(review).not.toContainText(text)
  await page.keyboard.press('Escape')
  const draft = await getDraft()
  if (!draft) throw new Error('Missing saved draft')
  const { runId } = await runs.startRun({ flowId: flow.id, draft, inputJson: '{"id":"123"}' }, caller)
  await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
  const versions = createClient(VersionService, transport)
  const { flow: restored } = await versions.restoreVersion({
    flowId: flow.id, expectedDraftVersion: draft.draftVersion, version: flow.draftVersion,
  }, caller)
  expect(restored?.nodes[2].description).toBeUndefined()
  await expect(step.getByRole('note')).toHaveCount(0)
  await page.goto(`/flows/${flow.id}?run=${runId}`)
  await step.getByRole('button', { name: /Open description for/ }).click()
  await expect(page.getByRole('tabpanel', { name: 'Description' })).toContainText(text)
  await expect(page.getByRole('radio', { name: 'Attached sticky note' })).toBeDisabled()
  expect((await getDraft())?.nodes[2].description).toBeUndefined()
})

test('node descriptions on duplicate nodes can be edited and removed independently', async ({ page, baseURL }) => {
  await open(page, baseURL)
  const original = node(page, 'a')
  const copy = node(page, 'noop1')
  const close = page.locator('[data-close-details]')
  await original.dblclick()
  await page.getByRole('tab', { name: 'Description', exact: true }).click()
  await page.getByLabel('Description rich text').fill('First step')
  await page.getByRole('radio', { name: 'Attached sticky note' }).check()
  await close.click()
  await original.click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Duplicate node', exact: true }).click()
  await expect(copy.getByRole('note')).toContainText('First step')
  const source = await box(node(page, 'start').locator('.vue-flow__handle-right').first())
  const attachment = await box(copy.getByRole('note'))
  await drag(page, { x: source.x + source.width / 2, y: source.y + source.height / 2 },
    { x: attachment.x + attachment.width / 2, y: attachment.y + attachment.height / 2 })
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
  await expect(page.getByRole('combobox', { name: 'Search nodes' })).toBeHidden()
  await copy.getByRole('button', { name: /Open description for/ }).press('Enter')
  await page.getByLabel('Description rich text').fill('Second step')
  await close.click()
  await expect(original.getByRole('note')).toContainText('First step')
  await original.click({ position: { x: 16, y: 28 } })
  await canvas(page).press('Delete')
  await expect(original).toHaveCount(0)
  await expect(canvas(page).getByRole('note')).toHaveCount(1)
  await expect(copy.getByRole('note')).toContainText('Second step')
})

test('node descriptions follow grouped children and leave standalone notes independent', async ({ page, baseURL }) => {
  await open(page, baseURL)
  const step = node(page, 'a')
  const note = node(page, 'note')
  const details = page.getByRole('tab', { name: 'Description', exact: true })
  const close = page.locator('aside').getByRole('button', { name: 'Close', exact: true })
  await step.dblclick()
  await details.click()
  await page.getByRole('textbox', { name: 'Description rich text' }).fill('Belongs to A')
  await page.getByRole('radio', { name: 'Attached sticky note' }).check()
  await close.click()
  const card = step.getByText('Belongs to A')
  await expect(card).toBeVisible()
  await step.click()
  await node(page, 'b').click({ modifiers: ['Shift'] })
  await step.click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Group nodes' }).click()
  const group = node(page, 'group1')
  await details.click()
  await page.getByRole('textbox', { name: 'Description rich text' }).fill('Group context')
  await page.getByRole('radio', { name: 'Info icon' }).check()
  await close.click()
  const before = await box(card)
  const heading = await box(group.locator('.frame-heading'))
  await drag(page, { x: heading.x + 80, y: heading.y + 20 }, { x: heading.x + 140, y: heading.y + 60 })
  await expect.poll(async () => (await box(card)).x).toBeGreaterThan(before.x + 30)
  await group.getByRole('button', { name: 'Collapse frame' }).click()
  await expect(card).toBeHidden()
  await group.getByRole('button', { name: /Show description for/ }).click()
  await expect(page.getByRole('dialog')).toContainText('Group context')
  await page.keyboard.press('Escape')
  await group.getByRole('button', { name: 'Expand frame' }).click()
  await expect(card).toBeVisible()
  await note.dblclick()
  await page.getByLabel('Note rich text').fill('Visible note')
  await details.click()
  await page.getByLabel('Description rich text').fill('Hidden context')
  await close.click()
  await expect(note).toContainText('Visible note')
  await expect(note).not.toContainText('Hidden context')
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
})

test('node descriptions stay with the step and protect the draft from older writers', async ({ page, baseURL }) => {
  const { flow, caller, transport } = await open(page, baseURL, undefined, 'orders')
  const flows = createClient(FlowService, transport)
  const step = node(page, 'a')
  const details = page.getByRole('tab', { name: 'Description', exact: true })
  const close = page.locator('aside').getByRole('button', { name: 'Close', exact: true })
  const icon = step.getByRole('button', { name: 'Show description for Normalize order' })
  const card = step.getByRole('button', { name: 'Open description for Normalize order' })
  await step.dblclick()
  await details.click()
  await page.getByText('Markdown', { exact: true }).click()
  const editor = page.getByLabel('Description Markdown')
  const text = '**Invoice** {{ $json.id }}'
  await editor.fill(text)
  await expect(page.getByRole('radio', { name: 'Hidden (default)' })).toBeChecked()
  await expect(icon).toHaveCount(0)
  await expect(card).toHaveCount(0)
  await page.getByRole('radio', { name: 'On hover' }).check()
  await close.click()
  await step.hover()
  await expect(page.getByRole('tooltip')).toContainText('Invoice {{ $json.id }}')
  await page.keyboard.press('Escape')
  await expect(page.getByRole('tooltip')).toHaveCount(0)
  await step.focus()
  await expect(page.getByRole('tooltip')).toBeVisible()
  await step.press('Enter')
  await details.click()
  await page.getByRole('radio', { name: 'Info icon' }).check()
  await close.click()
  await icon.press('Enter')
  await expect(page.getByRole('dialog', { name: 'Description for Normalize order' })).toContainText('Invoice')
  await page.keyboard.press('Escape')
  await expect(icon).toBeFocused()
  await step.dblclick()
  await details.click()
  await page.getByRole('radio', { name: 'Attached sticky note' }).check()
  await close.click()
  await expect(card).toBeVisible()
  await page.getByRole('button', { name: /^Save draft/ }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  const saved = (await flows.getFlow({ id: flow.id }, caller)).flow
  if (!saved) throw new Error('Missing draft')
  expect(saved.nodes.find(n => n.id === 'a')?.description).toMatchObject({ text, display: 'sticky' })
  expect(saved.edges).toEqual(flow.edges)
  await expect(flows.saveFlow({ flow, expectedDraftVersion: saved.draftVersion }, caller)).rejects.toThrow(/node descriptions/)
  await page.reload()
  await expect(page.locator('.vue-flow__node')).toHaveCount(4)
  await card.click()
  await expect(details).toBeFocused()
  await expect(editor).toHaveValue(text)
  await page.getByRole('button', { name: 'Expand node details' }).click()
  await expect(editor).toHaveValue(text)
  await page.getByRole('button', { name: 'Restore sidebar' }).click()
  await editor.fill('')
  await close.click()
  await expect(card).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo', exact: true }).click()
  await expect(card).toBeVisible()
  await page.getByRole('button', { name: 'Redo', exact: true }).click()
  await expect(card).toHaveCount(0)
})

for (const role of ['editor', 'viewer'] as const) {
  test(`replacement excludes ${role === 'editor' ? 'notes' : 'read-only views'}`, async ({ page, baseURL }) => {
    await open(page, baseURL, role)
    await node(page, role === 'editor' ? 'note' : 'a').click({ button: 'right' })
    await expect(page.getByRole('menuitem', { name: 'Open details' })).toBeVisible()
    await expect(page.getByRole('menuitem', { name: /Replace node/ })).toHaveCount(0)
    await expect(page.getByRole('menuitem', { name: 'Extract as sub-flow…' })).toHaveCount(0)
  })
}

test('failed and cancelled runtime port inspections leave replacement untouched', async ({ page, baseURL }) => {
  await open(page, baseURL)
  const replace = async () => {
    await node(page, 'a').click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Replace node…' }).click()
    const search = page.getByRole('combobox', { name: 'Search nodes' })
    await search.fill('Internal Table')
    await search.press('Enter')
  }
  const endpoint = '**/wormation.v1.FlowService/InspectNodePorts'
  await page.route(endpoint, route => route.abort(), { times: 1 })
  await replace()
  await expect(page.getByText('Could not load node ports', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Undo', exact: true })).toBeDisabled()
  const delayed = page.waitForEvent('requestfailed', request => request.url().endsWith('/InspectNodePorts'))
  await page.route(endpoint, async route => {
    const result = await route.fetch()
    await page.keyboard.press('Escape')
    await route.fulfill({ response: result })
  })
  await replace()
  await delayed
  await expect(node(page, 'a')).toContainText('No Operation')
  await expect(page.getByRole('button', { name: 'Undo', exact: true })).toBeDisabled()
})

test('output order follows the sidebar, persists and changes the ordered worker walk', async ({ page, baseURL }) => {
  const { flow, caller, transport } = await open(page, baseURL, undefined, 'split')
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  async function visitOrder() {
    const { flow: draft } = await flows.getFlow({ id: flow.id }, caller)
    const { runId } = await runs.startRun({ flowId: flow.id, draft, inputJson: '{}' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    const { state } = await runs.getRun({ runId }, caller)
    return state?.nodes.filter(n => n.status === 'succeeded')
      .sort((a, b) => a.startedAt.localeCompare(b.startedAt)).map(n => n.nodeId)
  }
  expect(await visitOrder()).toEqual(['start', 'b', 'a'])
  const original = await positions(page)
  const priority = (id: string) => node(page, id).getByRole('img', { name: /Output priority/ })
  const panel = page.getByRole('region', { name: 'Output Order' })
  const save = page.getByRole('button', { name: /^Save draft/ })
  await expect(priority('a')).toHaveCount(0)
  await node(page, 'start').dblclick()
  await expect(priority('b')).toHaveText('1')
  await expect(priority('a')).toHaveText('2')
  await expect(priority('start')).toHaveCount(0)
  await expect(save).toBeDisabled()
  const grip = panel.getByRole('button', { name: 'Reorder a', exact: true })
  await grip.dragTo(panel.getByRole('listitem').first())
  await expect(priority('a')).toHaveText('1')
  await expect(priority('b')).toHaveText('2')
  await expect(save).toBeEnabled()
  await page.getByRole('button', { name: 'Undo', exact: true }).click()
  await expect(priority('b')).toHaveText('1')
  await expect(save).toBeDisabled()
  await page.getByRole('button', { name: 'Redo', exact: true }).click()
  await expect(priority('a')).toHaveText('1')
  await grip.press('ArrowDown')
  await expect(grip).toBeFocused()
  await expect(priority('a')).toHaveText('2')
  await panel.getByRole('button', { name: 'Move a up' }).click()
  await expect(priority('a')).toHaveText('1')
  await page.getByRole('tab', { name: 'Settings', exact: true }).click()
  await expect(priority('a')).toHaveCount(0)
  await page.getByRole('tab', { name: 'Parameters', exact: true }).click()
  await expect(priority('a')).toHaveText('1')
  await page.locator('aside').getByRole('button', { name: 'Close', exact: true }).click()
  await expect(priority('a')).toHaveCount(0)
  expect(await positions(page)).toEqual(original)
  await save.click()
  await expect(page.getByText('Saved', { exact: true }).first()).toBeVisible()
  const saved = (await flows.getFlow({ id: flow.id }, caller)).flow
  expect(saved?.edges).toEqual([...flow.edges].reverse())
  expect(await visitOrder()).toEqual(['start', 'a', 'b'])
  await page.reload()
  await node(page, 'start').dblclick()
  await expect(priority('a')).toHaveText('1')
  await expect(save).toBeDisabled()
})

test('output order survives autosave, publication review, duplication and JSON import', async ({ page, baseURL }) => {
  const { flow, caller, transport } = await open(page, baseURL, undefined, 'schedule')
  const flows = createClient(FlowService, transport)
  const first = node(page, 'a').getByRole('img', { name: 'Output priority 1 of 2' })
  await enableAutosave(page)
  await node(page, 'start').dblclick()
  await page.getByRole('button', { name: 'Expand node details' }).click()
  await page.getByRole('button', { name: 'Move Price up' }).click()
  await page.getByRole('button', { name: 'Restore sidebar' }).click()
  await expect(first).toHaveText('1')
  await page.locator('[data-close-details]').click()
  await expect.poll(async () => (await flows.getFlow({ id: flow.id }, caller)).flow?.edges,
    { timeout: 10000 }).toEqual([...flow.edges].reverse())
  await page.getByRole('button', { name: 'Publish', exact: true }).click()
  await expect(page.getByText('Connection order changed.', { exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  const download = page.waitForEvent('download')
  await chooseFlowAction(page, 'Export JSON')
  const file = await (await download).path()
  if (!file) throw Error('Missing flow export')
  await page.goto('/flows?view=flat')
  await page.getByRole('button', { name: `Actions for flow ${flow.name}`, exact: true }).click()
  await page.getByRole('menuitem', { name: 'Duplicate', exact: true }).click()
  await expect(page.getByLabel('Flow name', { exact: true })).toHaveValue(`${flow.name} copy`)
  await node(page, 'start').dblclick()
  await expect(first).toHaveText('1')
  await page.goto('/flows?view=flat')
  await page.locator('input[type="file"]').setInputFiles(file)
  await node(page, 'start').dblclick()
  await expect(first).toHaveText('1')
})

test('output order checks MCP permissions and draft version and reports an order-only conflict', async ({ page, baseURL }) => {
  const { flow, caller, transport } = await open(page, baseURL, undefined, 'split')
  const auth = createClient(AuthService, transport)
  const patch = async (scopes: string[], version: number) => {
    const api = await auth.issueApiToken({ name: `Order ${crypto.randomUUID()}`, scopes }, caller)
    const tool = mcpClient('http://127.0.0.1:18380/mcp', api.token)
    return tool('patch_flow', { id: flow.id, expected_draft_version: version,
      operations: [{ op: 'reorder_outputs', node: 'start', targets: ['a', 'b'] }] })
  }
  const version = Number(flow.draftVersion)
  const write = ['flows:read', 'flows:write']
  expect((await patch(['flows:read'], version)).isError).toBeTruthy()
  expect((await patch(write, version + 1)).isError).toBeTruthy()
  await page.getByLabel('Flow name', { exact: true }).fill('My local name')
  expect((await patch(write, version)).isError).toBeFalsy()
  await page.getByRole('button', { name: 'Compare', exact: true }).click()
  await expect(page.getByText('Connection order differs', { exact: true })).toBeVisible()
  const saved = (await createClient(FlowService, transport).getFlow({ id: flow.id }, caller)).flow
  expect(saved?.edges).toEqual([...flow.edges].reverse())
  expect(saved?.draftVersion).toBe(flow.draftVersion + 1n)
})

test('toolbar and shortcuts share undo history and save only changed drafts', async ({ page, baseURL }) => {
  await open(page, baseURL)
  const undo = page.getByRole('button', { name: 'Undo', exact: true })
  const redo = page.getByRole('button', { name: 'Redo', exact: true })
  const save = page.getByRole('button', { name: /^Save draft/ })
  let saves = 0
  page.on('request', request => {
    if (request.url().endsWith('/wormation.v1.FlowService/SaveFlow')) saves++
  })

  await node(page, 'b').click()
  await expect(save).toBeDisabled()
  await expect(undo).toBeDisabled()
  await expect(redo).toBeDisabled()
  await canvas(page).press('Delete')
  await expect(node(page, 'b')).toHaveCount(0)
  await expect(save).toBeEnabled()
  await undo.click()
  await expect(node(page, 'b')).toBeVisible()
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
  await expect(undo).toBeDisabled()
  await expect(save).toBeDisabled()
  await canvas(page).press('ControlOrMeta+s')

  await redo.click()
  await expect(node(page, 'b')).toHaveCount(0)
  await expect(redo).toBeDisabled()
  await save.click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeDisabled()
  await expect(page.getByRole('button', { name: 'Publish', exact: true })).toBeEnabled()
  await canvas(page).press('ControlOrMeta+z')
  await expect(save).toBeEnabled()
  await redo.click()
  await expect(save).toBeDisabled()
  expect(saves).toBe(1)
})

test('quick add builds and runs an inline loop without selecting a target', async ({ page, baseURL }) => {
  await open(page, baseURL)
  await node(page, 'b').locator('.vue-flow__handle-right').first().hover()
  await node(page, 'b').getByRole('button', { name: /Add a node after/ }).first().click()
  const search = page.getByRole('combobox', { name: 'Search nodes' })
  await search.fill('Loop over items')
  await search.press('Enter')
  const frame = node(page, 'loop1')
  await expect(frame).toBeVisible()
  await page.keyboard.press('Escape')
  await frame.getByRole('button', { name: 'Add step inside loop' }).click()
  await search.fill('Aggregate')
  await search.press('Enter')
  await expect(node(page, 'aggregate1')).toBeVisible()
  await page.getByRole('button', { name: 'Load input', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Test this node', exact: true })).toBeEnabled()
  await expect(frame).toContainText('Input preview · First batch · 1 item')
  await page.keyboard.press('Escape')
  await chooseFlowAction(page, 'Run input…')
  const input = page.getByRole('dialog', { name: 'Run input' })
  await input.getByLabel('Run input JSON').fill('[{"a":1},{"a":2}]')
  await input.getByRole('button', { name: 'Execute', exact: true }).click()
  await expect(frame).toContainText('succeeded · 2 / 2')
  const progress = await box(frame.getByText(/View iterations/))
  const step = await box(node(page, 'aggregate1'))
  expect(progress.y).toBeGreaterThan(step.y + step.height)
  const entry = page.locator('.vue-flow__edge[data-id*="loop1:body"] .vue-flow__edge-path')
  await expect(entry).toHaveCount(1)
  expect(await entry.evaluate(path => path.getBoundingClientRect().height)).toBeLessThan(1)
  await frame.getByText(/View iterations/).click()
  await expect(page.getByRole('link', { name: 'Batch 2' })).toBeVisible()
})

test('loop frames use node ports and retain resized dimensions after reload', async ({ page, baseURL }) => {
  await open(page, baseURL)
  await node(page, 'b').click({ button: 'right' })
  await page.getByRole('menuitem', { name: /Loop over items/ }).click()
  await page.keyboard.press('Escape')
  const loop = node(page, 'loop1')
  const size = () => loop.evaluate(el => [el.clientWidth, el.clientHeight])
  const original = await size()
  for (const side of ['left', 'right']) {
    const port = `.vue-flow__handle-${side}:not(.body-port)`
    const appearance = (el: Locator) => el.locator(port).first().evaluate(h => {
      const style = getComputedStyle(h)
      return [style.width, style.height, style.borderRadius, style.borderWidth, style.backgroundColor]
    })
    expect(await appearance(loop)).toEqual(await appearance(node(page, 'b')))
  }
  await loop.locator('.frame-heading strong').click()
  const handle = await box(loop.locator('.vue-flow__resize-control.handle.bottom.right'))
  const from = { x: handle.x + handle.width / 2, y: handle.y + handle.height / 2 }
  await drag(page, from, { x: from.x + 65, y: from.y + 55 })
  await expect.poll(async () => (await size())[0]).toBeGreaterThan(original[0])
  const resized = await size()
  expect(resized[1]).toBeGreaterThan(original[1])
  await canvas(page).press('ControlOrMeta+z')
  await expect.poll(size).toEqual(original)
  await canvas(page).press('ControlOrMeta+Shift+z')
  await expect.poll(size).toEqual(resized)
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await expect.poll(size).toEqual(resized)
})

test('visual frames move connected nodes together and ungroup without losing edges', async ({ page, baseURL }) => {
  await open(page, baseURL)
  for (const id of ['a', 'b']) await node(page, id).click({ modifiers: ['Shift'] })
  await node(page, 'a').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Group nodes' }).click()
  await page.keyboard.press('Escape')
  const group = node(page, 'group1')
  const before = await box(node(page, 'a'))
  const heading = await box(group.locator('.frame-heading'))
  const x = heading.x + heading.width / 2
  await drag(page, { x, y: heading.y + 20 }, { x: x + 80, y: heading.y + 60 })
  await expect.poll(async () => (await box(node(page, 'a'))).x).toBeGreaterThan(before.x + 30)
  await group.getByTitle('Ungroup nodes').click()
  await expect(group).toHaveCount(0)
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
  await canvas(page).press('ControlOrMeta+z')
  await expect(group).toBeVisible()
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
  await group.getByRole('button', { name: 'Collapse frame' }).click()
  await expect(node(page, 'a')).toBeHidden()
  await group.locator('.frame-heading strong').click()
  await canvas(page).press('Delete')
  await expect(group).toHaveCount(0)
  await expect(node(page, 'a')).toBeVisible()
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
})

test('inline frames wrap nested loops, save, collapse and unwrap without a sub-flow', async ({ page, baseURL }) => {
  await open(page, baseURL)
  for (const id of ['a', 'b']) await node(page, id).click({ modifiers: ['Shift'] })
  await node(page, 'a').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Wrap in loop' }).click()
  await expect(node(page, 'loop1')).toBeVisible()
  await page.keyboard.press('Escape')
  await node(page, 'b').click({ button: 'right' })
  await page.getByRole('menuitem', { name: /Loop over items/ }).click()
  await expect(node(page, 'loop2')).toBeVisible()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node(page, 'loop1').getByRole('button', { name: 'Collapse frame' }).click()
  await expect(node(page, 'b')).toBeHidden()
  await node(page, 'loop1').getByRole('button', { name: 'Expand frame' }).click()
  await expect(node(page, 'b')).toBeVisible()
  await node(page, 'loop2').getByTitle('Unwrap loop').click()
  await expect(node(page, 'loop2')).toHaveCount(0)
  await expect(node(page, 'b')).toBeVisible()
})

test('single-step extraction works from both menus, preserves rows and leaves the published parent alone', async ({ page, baseURL }) => {
  const { flow, caller, transport } = await open(page, baseURL, undefined, 'orders')
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const orders = [{ id: 8 }, { id: 2 }, { id: 5 }]
  async function checkRows(runId: string, count: bigint) {
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    const data = await runs.getNodeData({ runId, nodeId: 'b', side: DataSide.OUTPUT }, caller)
    expect(JSON.parse(data.itemsJson)).toEqual(orders.map(({ id }) => ({ saved: `Order ${id}` })))
    expect((await runs.listChildRuns({ runId, nodeId: 'executeFlow1', limit: 2 }, caller)).total).toBe(count)
  }
  const before = await runs.startRun({ flowId: flow.id, draft: flow, inputJson: JSON.stringify(orders) }, caller)
  await checkRows(before.runId, 0n)
  const extract = page.getByRole('menuitem', { name: 'Extract as sub-flow…' })
  const name = page.getByRole('textbox', { name: 'Sub-flow name' })
  const publish = page.getByRole('button', { name: 'Publish child and replace node' })
  let saves = 0
  page.on('request', request => { if (request.url().endsWith('/SaveFlow')) saves++ })
  await node(page, 'b').click({ modifiers: ['Shift'] })
  await canvas(page).press('Shift+F10')
  await extract.click()
  await expect(name).toHaveValue('b')
  await page.keyboard.press('Escape')
  await node(page, 'a').getByRole('button', { name: 'Node actions' }).press('Enter')
  await extract.focus()
  await page.keyboard.press('Enter')
  await expect(name).toHaveValue('Normalize order')
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  expect(saves).toBe(0)
  await node(page, 'a').click({ button: 'right' })
  await extract.click()
  await name.fill('  ')
  await expect(publish).toBeDisabled()
  await name.fill('  Reusable orders  ')
  await publish.click()
  await expect(page.getByRole('link', { name: 'Open sub-flow' })).toBeVisible()
  await expect(node(page, 'a')).toHaveCount(0)
  await page.keyboard.press('Escape')
  await canvas(page).press('ControlOrMeta+z')
  await expect(node(page, 'a')).toBeVisible()
  await canvas(page).press('ControlOrMeta+Shift+z')
  await expect(node(page, 'executeFlow1')).toBeVisible()
  expect(saves).toBe(1)
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await expect(node(page, 'executeFlow1')).toBeVisible()
  const { flow: parent } = await flows.getFlow({ id: flow.id }, caller)
  expect(parent?.publishedVersion).toBe(flow.draftVersion)
  const call = parent?.nodes.find(n => n.id === 'executeFlow1')
  const config: unknown = JSON.parse(call?.configJson ?? '{}')
  if (!config || typeof config !== 'object' || !('flowId' in config) || typeof config.flowId !== 'string') throw Error('Missing child ID')
  expect(config).toEqual({ flowId: config.flowId, mode: 'once', wait: true })
  const { flow: child } = await flows.getFlow({ id: config.flowId }, caller)
  expect(child).toMatchObject({ name: 'Reusable orders', publishedVersion: 1n, nodes: [{ type: 'trigger.subflow' }, { id: 'a', name: 'Normalize order' }] })
  const after = await runs.startRun({ flowId: flow.id, draft: parent, inputJson: JSON.stringify(orders) }, caller)
  await checkRows(after.runId, 1n)

  // Author the same graph via MCP and run the saved draft.
  const api = await createClient(AuthService, transport).issueApiToken({
    name: 'Extract step', scopes: ['flows:read', 'flows:write', 'runs:execute', 'runs:read'],
  }, caller)
  const tool = mcpClient('http://127.0.0.1:18380/mcp', api.token)
  const invoke = async (name: string, args: Record<string, unknown>) => {
    const reply = await tool(name, args)
    if (reply.isError || !reply.structuredContent) throw Error(`${name}: ${JSON.stringify(reply.content)}`)
    return reply.structuredContent
  }
  const a = { id: 'a', type: 'core.set', config: normalize }
  const trigger = { id: 'subflow1', type: 'trigger.subflow' }
  const twin = await invoke('create_flow', { name: 'Parent', operations: [
    { op: 'add_node', ...a, after: 'start' }, { op: 'add_node', id: 'b', type: 'core.set', config: saveOrder, after: 'a' },
  ] })
  const read = await invoke('get_flow', { id: twin.id })
  expect(read.flow).toMatchObject({ draft_version: twin.draft_version })
  const validation = await invoke('validate_flow', { definition: { nodes: [trigger, a], edges: [{ from: trigger.id, to: 'a' }] } })
  expect(validation).toMatchObject({ valid: true, warnings: [] })
  const copy = await invoke('create_flow', { name: 'Child', operations: [
    { op: 'remove_node', node: 'start' }, { op: 'add_node', ...trigger }, { op: 'add_node', ...a, after: trigger.id },
  ] })
  await invoke('publish_flow', { id: copy.id, draft_version: copy.draft_version, published_version: null })
  await invoke('patch_flow', { id: twin.id, expected_draft_version: twin.draft_version, operations: [
    { op: 'remove_node', node: 'a' },
    { op: 'add_node', id: 'executeFlow1', type: 'core.executeFlow', after: 'start', config: { ...config, flowId: copy.id } },
    { op: 'connect', from: 'executeFlow1', to: 'b' },
  ] })
  expect((await invoke('get_flow', { id: twin.id })).edges).toMatchObject([{ from: 'start', to: 'executeFlow1' }, { from: 'executeFlow1', to: 'b' }])
  const result = await invoke('run_flow', { flow_id: twin.id, input: orders })
  await checkRows(String(result.run_id), 1n)
})

test('single-step extraction skips empty input, passes empty results and propagates child errors', async ({ page, baseURL }) => {
  const { flow, caller, transport } = await open(page, baseURL, undefined, 'pinned')
  await node(page, 'a').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Extract as sub-flow…' }).click()
  await expect(page.getByText(/Pinned output will be removed/)).toBeVisible()
  await page.getByRole('button', { name: 'Publish child and replace node' }).click()
  const link = page.getByRole('link', { name: 'Open sub-flow' })
  await expect(link).toBeVisible()
  const childId = new URL(await link.getAttribute('href') ?? '', baseURL).pathname.split('/').pop()
  if (!childId) throw Error('Missing child')
  await page.keyboard.press('Escape')
  await canvas(page).press('ControlOrMeta+z')
  await node(page, 'a').click({ button: 'right' })
  await expect(page.getByRole('menuitem', { name: 'Unpin output' })).toBeVisible()
  await page.keyboard.press('Escape')
  await canvas(page).press('ControlOrMeta+Shift+z')
  await expect(node(page, 'executeFlow1')).toBeVisible()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const { flow: extracted } = await flows.getFlow({ id: childId }, caller)
  expect(extracted?.nodes.find(n => n.id === 'a')?.pinDataJson).toBe('')
  const { flow: parent } = await flows.getFlow({ id: flow.id }, caller)
  if (!parent) throw Error('Missing parent')
  const filter = { type: 'core.filter', configJson: JSON.stringify({
    conditions: { combinator: 'and', conditions: [{ left: '{{ $json.id }}', operator: 'gt', right: '10' }] },
  }) }
  const run = async (status: string, upstream = false) => {
    const draft = upstream ? {
      id: parent.id, name: parent.name, nodes: [...parent.nodes, { id: 'filter', ...filter }],
      edges: [{ from: 'start', to: 'filter' }, { from: 'filter', to: 'executeFlow1' }, { from: 'executeFlow1', to: 'b' }],
    } : parent
    const { runId } = await runs.startRun({ flowId: flow.id, draft, inputJson: '[{"id":1}]' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe(status)
    expect((await runs.listChildRuns({ runId, nodeId: 'executeFlow1', limit: 2 }, caller)).total).toBe(upstream ? 0n : 1n)
    return (await runs.getRun({ runId }, caller)).state?.nodes
  }
  expect(await run('succeeded', true)).toContainEqual(expect.objectContaining({ nodeId: 'executeFlow1', status: 'skipped' }))
  const changeChild = async (step: typeof filter) => {
    const { flow: child } = await flows.getFlow({ id: childId }, caller)
    if (!child) throw Error('Missing child')
    await flows.saveFlow({
      flow: { ...child, nodes: child.nodes.map(n => n.id === 'a' ? { ...n, ...step } : n) },
      expectedDraftVersion: child.draftVersion,
    }, caller)
  }
  await changeChild(filter)
  expect(await run('succeeded')).toContainEqual(expect.objectContaining({ nodeId: 'b', status: 'skipped' }))
  await changeChild({ type: 'core.set', configJson: JSON.stringify({ assignments: [{ name: 'bad', value: '{{ 1 / 0 }}' }] }) })
  expect(await run('failed')).toContainEqual(expect.objectContaining({ nodeId: 'executeFlow1', status: 'failed' }))
})

for (const failure of ['publication failure', 'inspection failure', 'parent edit']) {
  test(`single-step extraction preserves the parent: ${failure}`, async ({ page, baseURL }) => {
    await open(page, baseURL)
    await node(page, 'a').click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Extract as sub-flow…' }).click()
    if (failure === 'parent edit') {
      await page.route('**/PublishFlow', async route => {
        await page.getByRole('textbox', { name: 'Flow name' }).fill('Edited during extraction')
        await route.continue()
      }, { times: 1 })
    } else if (failure === 'inspection failure') {
      await page.route('**/InspectNodeConfigs', route => route.request().postDataBuffer()?.includes('executeFlow1')
        ? route.fulfill({ status: 403 }) : route.continue())
    } else {
      await page.route('**/PublishFlow', route => route.fulfill({ status: 403 }), { times: 1 })
    }
    await page.getByRole('button', { name: 'Publish child and replace node' }).click()
    await expect(page.getByRole('button', { name: 'Open child' })).toBeVisible()
    await expect(node(page, 'a')).toBeVisible()
    await expect(node(page, 'executeFlow1')).toHaveCount(0)
    await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
  })
}

test('loop extraction publishes the child before replacing the chain and can be undone', async ({ page, baseURL }) => {
  await open(page, baseURL)
  for (const id of ['a', 'b']) await node(page, id).click({ modifiers: ['Shift'] })
  const extract = async () => {
    await node(page, 'b').click({ button: 'right' })
    await page.getByRole('menuitem', { name: /Extract as batch loop/ }).click()
    await page.getByRole('button', { name: 'Publish child and create loop' }).click()
  }
  await page.route('**/PublishFlow', route => route.abort(), { times: 1 })
  await extract()
  await expect(page.getByRole('button', { name: 'Open child' })).toBeVisible()
  await expect(node(page, 'a')).toBeVisible()
  await expect(node(page, 'b')).toBeVisible()
  await extract()
  await expect(node(page, 'executeFlow1')).toContainText('Loop over items')
  await expect(node(page, 'b')).toHaveCount(0)
  await expect(page.getByRole('link', { name: 'Open sub-flow' })).toBeVisible()
  await page.keyboard.press('Escape')
  await canvas(page).press('ControlOrMeta+z')
  await expect(node(page, 'b')).toBeVisible()
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
})

test('dragging a connector to empty canvas opens Quick Add and connects the chosen node', async ({ page, baseURL }) => {
  await open(page, baseURL)
  const output = node(page, 'b').locator('.vue-flow__handle-right').first()
  const plus = node(page, 'b').getByRole('button', { name: /Add a node after/ }).first()
  const search = page.getByRole('combobox', { name: 'Search nodes' })
  await output.hover()
  await plus.click()
  await expect(search).toBeFocused()
  await search.press('Escape')
  for (const handle of [output, plus]) {
    await expect(search).toBeHidden()
    await handle.hover()
    const bounds = await box(handle)
    const from = { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 }
    await drag(page, from, { x: from.x - 100, y: from.y + 180 })
    await expect(search).toBeFocused()
    if (handle === output) await search.press('Escape')
  }
  await search.fill('Limit')
  await search.press('Enter')
  await expect(page.locator('.vue-flow__node')).toHaveCount(5)
  await expect(page.locator('.vue-flow__edge')).toHaveCount(3)
})

async function selectSteps(page: Page) {
  const a = await box(node(page, 'a'))
  const b = await box(node(page, 'b'))
  await drag(page, { x: a.x - 20, y: a.y - 20 }, { x: b.x + b.width + 20, y: b.y + b.height + 20 }, true)
  await expect(selected(page)).toHaveCount(2)
}

test('selection and inspection are separate canvas actions', async ({ page, baseURL }) => {
  await open(page, baseURL)
  const details = page.locator('aside header small')
  await node(page, 'a').click()
  await expect(node(page, 'a')).toHaveClass(/selected/)
  await expect(details).toHaveCount(0)
  await page.keyboard.press('Enter')
  await expect(details).toHaveText('a · Behavior v1')
  await node(page, 'start').click()
  await expect(details).toHaveText('start · Behavior v1')
  await page.keyboard.press('Escape')
  await expect(details).toHaveCount(0)
  await expect(node(page, 'start')).toHaveClass(/selected/)
  await page.keyboard.press('Escape')
  await expect(selected(page)).toHaveCount(0)
  await node(page, 'a').dblclick()
  await expect(details).toHaveText('a · Behavior v1')
  await canvas(page).click({ position: { x: 120, y: 130 } })
  await expect(details).toHaveCount(0)
  await expect(selected(page)).toHaveCount(0)
})

test('Shift+Arrow selects connected nodes on each side of the clicked node without moving it', async ({ page, baseURL }) => {
  await open(page, baseURL)
  const ids = () => selected(page).evaluateAll(items => items.map(item => item.getAttribute('data-id')).sort())
  const original = await positions(page)
  await node(page, 'a').click()
  await page.keyboard.press('Shift+ArrowRight')
  await expect.poll(ids).toEqual(['a', 'b'])
  await page.keyboard.press('Shift+ArrowLeft')
  await expect.poll(ids).toEqual(['a', 'start'])
  await node(page, 'start').click()
  await page.keyboard.press('Shift+ArrowRight')
  await expect.poll(ids).toEqual(['a', 'b', 'start'])
  await node(page, 'note').click()
  await page.keyboard.press('Shift+ArrowRight')
  await expect.poll(ids).toEqual(['note'])
  expect(await positions(page)).toEqual(original)
})

test('right-click inside a multi-selection opens canvas actions without clearing it', async ({ page, baseURL }) => {
  await open(page, baseURL)
  const menu = page.getByRole('menu', { name: 'Canvas actions' })
  await selectSteps(page)
  await page.locator('.vue-flow__nodesselection-rect').click({ button: 'right' })
  await expect(menu).toBeInViewport()
  await page.keyboard.press('Escape')
  await expect(selected(page)).toHaveCount(2)

  await canvas(page).click({ position: { x: 120, y: 130 } })
  for (const id of ['a', 'b']) await node(page, id).click({ modifiers: ['Shift'] })
  await node(page, 'a').click({ button: 'right' })
  await expect(menu).toBeInViewport()
  await expect(selected(page)).toHaveCount(2)
})

test('editor aligns, saves, and adds notes from canvas actions', async ({ page, baseURL }) => {
  await open(page, baseURL, 'editor')
  const align = page.getByRole('button', { name: 'Align nodes' })
  const menu = page.getByRole('menu', { name: 'Canvas actions' })
  await canvas(page).press('Shift+F10')
  await expect(menu).toBeInViewport({ ratio: 1 })
  await page.keyboard.press('End')
  await expect(menu.getByRole('menuitem', { name: 'Add sticky note' })).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(canvas(page)).toBeFocused()
  await align.click()
  await page.getByRole('menuitem', { name: 'Top to bottom' }).click()
  await expect.poll(async () => (await box(node(page, 'b'))).y).toBeGreaterThan((await box(node(page, 'a'))).y)
  const aligned = await positions(page)
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await expect.poll(() => positions(page)).toEqual(aligned)
  await canvas(page).press('ControlOrMeta+Shift+f')
  await page.getByRole('button', { name: 'Align nodes: Left to right' }).click()
  await expect.poll(() => positions(page)).not.toEqual(aligned)
  const pane = page.locator('.vue-flow__pane')
  const edge = await box(pane)
  await pane.click({ button: 'right', position: { x: edge.width - 6, y: 5 } })
  await expect(menu).toBeInViewport({ ratio: 1 })
  await menu.getByText('Top to bottom').click()
  await expect.poll(() => positions(page)).toEqual(aligned)
  await page.getByRole('button', { name: 'Zoom Out', exact: true }).click()
  await canvas(page).hover()
  const before = await viewport(page)
  await page.mouse.wheel(80, 90)
  await expect.poll(() => viewport(page)).not.toBe(before)
  const panned = await viewport(page)
  await align.click()
  await page.getByRole('menuitem', { name: 'Top to bottom' }).click()
  expect(await viewport(page)).toBe(panned)
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  const point = { x: 110, y: 120 }
  await canvas(page).click({ button: 'right', position: point })
  await menu.getByText('Add sticky note').click()
  const note = page.locator('.vue-flow__node').last()
  await expect(page.locator('.rm-node.note')).toHaveCount(2)
  const bounds = await box(canvas(page))
  await expect.poll(async () => Math.abs((await box(note)).x - bounds.x - point.x)).toBeLessThan(2)
  expect(Math.abs((await box(note)).y - bounds.y - point.y)).toBeLessThan(2)
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
  await canvas(page).press('ControlOrMeta+z')
  await expect(page.locator('.rm-node.note')).toHaveCount(1)
  await expect.poll(() => positions(page)).toEqual(aligned)
})

test('sticky note formatting, resize history and persistence', async ({ page, baseURL }) => {
  await open(page, baseURL)
  const note = node(page, 'note')
  const toolbar = page.locator('.vue-flow__node-toolbar')
  await note.click()
  await toolbar.getByRole('button', { name: 'Warning' }).click()
  await expect(note.getByRole('img', { name: 'Warning' })).toBeVisible()
  await expect(toolbar.getByRole('button', { name: 'orange background' })).toHaveAttribute('aria-pressed', 'true')
  await toolbar.getByRole('button', { name: 'blue background' }).click()
  const width = () => note.evaluate(el => el.clientWidth)
  const resize = async (side: string, delta: number) => {
    const handle = await box(note.locator(`.vue-flow__resize-control.handle.${side}`))
    const from = { x: handle.x + handle.width / 2, y: handle.y + handle.height / 2 }
    await drag(page, from, { x: from.x + delta, y: from.y + delta })
  }
  await resize('bottom.right', 80)
  await expect.poll(width).toBeGreaterThan(200)
  const first = await width()
  const initialPosition = await transform(note)
  await resize('top.left', -48)
  await expect.poll(width).toBeGreaterThan(first)
  const second = await width()
  const finalPosition = await transform(note)
  expect(finalPosition).not.toBe(initialPosition)
  await canvas(page).press('ControlOrMeta+z')
  await expect.poll(width).toBe(first)
  await expect.poll(() => transform(note)).toBe(initialPosition)
  await canvas(page).press('ControlOrMeta+Shift+z')
  await expect.poll(width).toBe(second)
  await note.click()
  await toolbar.getByRole('button', { name: 'Edit note' }).click()
  const rich = page.getByRole('textbox', { name: 'Note rich text' })
  await rich.click()
  await rich.pressSequentially('Draft')
  await rich.press('Backspace')
  await rich.press('Delete')
  await rich.press('ControlOrMeta+a')
  await page.getByRole('button', { name: 'Bold', exact: true }).click()
  await expect(note.locator('strong')).toHaveText('Draf')
  await page.getByText('Markdown', { exact: true }).click()
  await expect(page.getByLabel('Note Markdown')).toHaveValue('**Draf**')
  await page.getByLabel('Note Markdown').fill('## Next steps\n\n- [x] Done')
  await expect(note.locator('h2')).toHaveText('Next steps')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await expect(note.locator('h2')).toHaveText('Next steps')
  await expect.poll(width).toBe(second)
  await expect.poll(() => transform(note)).toBe(finalPosition)
  await note.click()
  await expect(toolbar.getByRole('button', { name: 'blue background' })).toHaveAttribute('aria-pressed', 'true')
  await expect(note.getByRole('img', { name: 'Warning' })).toBeVisible()
  await resize('bottom.right', -500)
  await expect.poll(width).toBe(160)
  await toolbar.getByRole('button', { name: 'Edit note' }).click()
  await page.getByLabel('Custom background', { exact: true }).fill('#7c3aed')
  await expect(note.locator('.node-tile')).toHaveCSS('background-color', 'rgb(124, 58, 237)')
  await page.getByLabel('Show title').uncheck()
  await page.getByLabel('Font size').selectOption('lg')
  await page.getByRole('button', { name: 'Reset size' }).click()
  await expect.poll(width).toBe(200)
  await expect(note.locator('[data-font="lg"]')).toBeVisible()
  await expect(note.getByRole('img', { name: 'Warning' })).toHaveCount(0)
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await expect(note.locator('[data-font="lg"]')).toBeVisible()
  await expect(note.locator('.node-tile')).toHaveCSS('background-color', 'rgb(124, 58, 237)')
  await expect.poll(width).toBe(200)
})

test('sticky note inspection for a viewer', async ({ page, baseURL }) => {
  await open(page, baseURL, 'viewer')
  await node(page, 'note').dblclick()
  await expect(page.locator('.vue-flow__resize-control')).toHaveCount(0)
  await expect(page.locator('.vue-flow__node-toolbar')).toHaveCount(0)
  await expect(page.getByLabel('Note rich text')).toHaveAttribute('contenteditable', 'false')
  await page.getByText('Markdown', { exact: true }).click()
  await expect(page.getByLabel('Note Markdown')).not.toBeEditable()
  await expect(page.getByRole('button', { name: 'Reset size' })).toBeDisabled()
})

test('viewer can inspect but cannot mutate selected nodes', async ({ page, baseURL }) => {
  await open(page, baseURL, 'viewer')
  await expect(page.getByRole('button', { name: 'Align nodes' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /^(Undo|Redo)$/ })).toHaveCount(0)
  await node(page, 'a').dblclick()
  await expect(page.locator('aside header small')).toHaveText('a · Behavior v1')
  await expect(selected(page)).toHaveCount(1)
  for (const key of ['d', 'Backspace', 'Delete']) await page.keyboard.press(key)
  await expect(node(page, 'a')).toBeVisible()
  await expect(page.locator('.rm-node.is-disabled')).toHaveCount(0)
})

test('only explicit edge deletion and incident edges are removed', async ({ page, baseURL }) => {
  await open(page, baseURL)
  const edge = page.locator('.vue-flow__edge').first()
  await edge.focus()
  await page.keyboard.press('Enter')
  await expect(edge).toHaveClass(/selected/)
  await node(page, 'b').click({ modifiers: ['Shift'] })
  await expect(edge).toHaveClass(/selected/)
  await canvas(page).press('Delete')
  await expect(page.locator('.vue-flow__edge')).toHaveCount(1)
  await expect(node(page, 'b')).toHaveCount(0)
  await edge.focus()
  await page.keyboard.press('Enter')
  await page.keyboard.press('Backspace')
  await expect(page.locator('.vue-flow__edge')).toHaveCount(0)
})

test('rectangle containment, Shift clicks, batch toggle, deletion and trigger protection', async ({ page, baseURL }) => {
  await open(page, baseURL)
  for (const zoom of [false, true]) {
    if (zoom) await page.getByRole('button', { name: 'Zoom Out', exact: true }).click()
    const pane = await box(canvas(page))
    const before = await viewport(page)
    await drag(page, { x: pane.x + 90, y: pane.y + 90 }, { x: pane.x + 130, y: pane.y + 130 })
    expect(await viewport(page)).not.toBe(before)
    const a = await box(node(page, 'a'))
    const b = await box(node(page, 'b'))
    await drag(page, { x: a.x - 20, y: a.y - 20 }, { x: b.x + 25, y: b.y + b.height + 20 }, true)
    await expect(selected(page)).toHaveCount(1)
    await node(page, 'b').click({ modifiers: ['Shift'] })
    await expect(selected(page)).toHaveCount(2)
    await node(page, 'b').click({ modifiers: ['Shift'] })
    await expect(selected(page)).toHaveCount(1)
    await canvas(page).click({ position: { x: 120, y: 130 } })
    await expect(selected(page)).toHaveCount(0)
  }
  await selectSteps(page)
  await page.keyboard.down('Shift')
  await node(page, 'a').click()
  await expect(selected(page)).toHaveCount(1)
  await node(page, 'a').click()
  await page.keyboard.up('Shift')
  await expect(selected(page)).toHaveCount(2)
  const disabled = page.locator('.rm-node.is-disabled')
  await canvas(page).press('Shift+F10')
  await expect(page.getByRole('menu', { name: 'Canvas actions' })).toBeInViewport()
  for (const key of ['d', 'Backspace', 'Delete', 'Escape']) await page.keyboard.press(key)
  const name = page.getByRole('textbox', { name: 'Flow name' })
  for (const key of ['d', 'Backspace', 'Delete']) await name.press(key)
  await expect(selected(page)).toHaveCount(2)
  await expect(disabled).toHaveCount(0)
  await canvas(page).focus()
  await page.keyboard.press('d')
  await expect(disabled).toHaveCount(2)
  await page.keyboard.press('d')
  await expect(disabled).toHaveCount(0)
  for (const key of ['Delete', 'Backspace']) {
    await selectSteps(page)
    await page.keyboard.press(key)
    await expect(page.locator('.vue-flow__node')).toHaveCount(2)
    await expect(page.locator('.vue-flow__edge')).toHaveCount(0)
    await page.keyboard.press('ControlOrMeta+z')
    await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
  }
  await node(page, 'a').click({ modifiers: ['Shift'] })
  await page.keyboard.press('d')
  await expect(disabled).toHaveCount(1)
  for (const id of ['start', 'note', 'b']) await node(page, id).click({ modifiers: ['Shift'] })
  await page.keyboard.press('Delete')
  await expect(page.getByText(/Keep at least one trigger/)).toBeVisible()
  await expect(selected(page)).toHaveCount(4)
  await page.keyboard.press('d')
  await expect(disabled).toHaveCount(2)
  await page.keyboard.press('d')
  await expect(disabled).toHaveCount(0)
  await page.keyboard.press('ControlOrMeta+z')
  await page.keyboard.press('ControlOrMeta+z')
  await expect(disabled).toHaveCount(1)
})

for (const path of ['single', 'node', 'bounds']) {
  test(`edge pan and one-step undo via ${path}`, async ({ page, baseURL }) => {
    await open(page, baseURL)
    if (path === 'bounds') await selectSteps(page)
    if (path === 'node') {
      for (const id of ['a', 'b']) await node(page, id).click({ modifiers: ['Shift'] })
    }
    const pane = await box(canvas(page))
    const source = await box(path === 'bounds' ? page.locator('.vue-flow__nodesselection-rect') : node(page, 'a'))
    const original = await positions(page)
    const minimap = page.locator('.vue-flow__minimap-svg')
    const initial = await minimap.getAttribute('viewBox')
    await page.mouse.move(source.x + source.width / 2, source.y + 36)
    await page.mouse.down()
    const x = pane.x + (path === 'bounds' ? 4 : pane.width - 4)
    const y = pane.y + (path === 'single' ? 200 : path === 'bounds' ? pane.height - 4 : 4)
    await page.mouse.move(x, y, { steps: 10 })
    const moving = await viewport(page)
    await expect.poll(() => viewport(page)).not.toBe(moving)
    await expect.poll(() => minimap.getAttribute('viewBox')).not.toBe(initial)
    const held = await box(node(page, 'a'))
    await expect.poll(() => viewport(page)).not.toBe(await viewport(page))
    const later = await box(node(page, 'a'))
    expect(Math.abs(later.x - held.x)).toBeLessThan(20)
    expect(Math.abs(later.y - held.y)).toBeLessThan(20)
    if (path === 'node') await page.keyboard.press('Escape')
    if (path === 'single') await page.mouse.move(pane.x + pane.width - 190, y, { steps: 4 })
    if (path !== 'bounds') {
      const idle = await viewport(page)
      await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
      expect(await viewport(page)).toBe(idle)
    }
    await page.mouse.up()
    const moved = await positions(page)
    const stopped = await viewport(page)
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
    expect(await viewport(page)).toBe(stopped)
    expect(moved).not.toEqual(original)
    if (path !== 'single') {
      const a = await box(node(page, 'a'))
      const b = await box(node(page, 'b'))
      expect(b.x - a.x).toBeCloseTo(250, 0)
      expect(b.y).toBeCloseTo(a.y, 0)
    }
    await page.keyboard.press('ControlOrMeta+z')
    await expect.poll(() => positions(page)).toEqual(original)
    await page.keyboard.press('ControlOrMeta+Shift+z')
    await expect.poll(() => positions(page)).toEqual(moved)
  })
}
