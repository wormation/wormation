import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { enableAutosave } from './flowActions'
import { createTestTransport } from './transport'

const credentials = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const tile = (page: Page, id: string) => page.locator(`.vue-flow__node[data-id="${id}"]`)
const wire = (page: Page, id: string) => page.locator(`.vue-flow__edge[data-id="${id}"]`)
const button = (page: Page, name: string | RegExp) => page.getByRole('button', { name, exact: true })
const pairs = (page: Page) => page.locator('.vue-flow__edge .link-edge')

async function setup(baseURL?: string) {
  const transport = createTestTransport(baseURL ?? '')
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login(credentials)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  return {
    caller, flows: createClient(FlowService, transport), team: createClient(TeamService, transport),
    versions: createClient(VersionService, transport),
  }
}

async function open(page: Page, id: string, { email, password } = credentials) {
  await page.goto(`/flows/${id}`)
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await button(page, 'Sign in').click()
  await expect(tile(page, 'start')).toBeVisible()
}

const wires = (edges: { from: string; fromPort: string; to: string; toPort: string }[] = []) =>
  edges.map(e => `${e.from}.${e.fromPort || 'main'} ${e.to}.${e.toPort || 'main'}`)

test('convert a wire, follow the link by keyboard and keep it through save and export', async ({ browser, page, baseURL }) => {
  const { caller, flows, team, versions } = await setup(baseURL)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Rejected orders',
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'check', type: 'core.if', x: 280, configJson: JSON.stringify({ conditions: { conditions: [{ left: '{{ $json.ok }}', operator: 'booleanIsTrue' }] } }) },
      { id: 'merge', type: 'core.merge', x: 1100, y: 300 },
      { id: 'other', type: 'core.noop', x: 600, y: -260 },
    ],
    edges: [
      { from: 'start', to: 'check' },
      { from: 'check', fromPort: 'false', to: 'merge', toPort: 'input2' },
      { from: 'check', fromPort: 'true', to: 'merge', toPort: 'input1' },
      { from: 'check', fromPort: 'true', to: 'other' },
    ],
  } }, caller)
  if (!flow) throw Error('Missing flow')
  await open(page, flow.id)

  const line = wire(page, 'check:false->merge:input2')
  await line.focus()
  await page.keyboard.press('Enter')
  await expect(button(page, 'Convert to link')).toBeVisible()
  await button(page, 'Convert to link').press('Enter')
  await expect(tile(page, 'linkOut1')).toContainText('→ 1 destination')
  await expect(tile(page, 'linkIn1')).toContainText('← 1 source')
  // The new Link Out is selected, so its line shows.
  await expect(pairs(page)).toHaveCount(1)
  await expect(pairs(page).locator('.vue-flow__edge-path')).not.toHaveCSS('stroke-dasharray', 'none')
  await expect(tile(page, 'linkOut1').locator('.add-stub')).toHaveCount(0)

  await page.locator('.vue-flow__pane').click({ position: { x: 30, y: 30 } })
  await expect(pairs(page)).toHaveCount(0)
  await button(page, 'Undo').click()
  await expect(tile(page, 'linkOut1')).toHaveCount(0)
  await expect(line).toHaveCount(1)
  await expect(button(page, 'Undo')).toBeDisabled()
  await button(page, 'Redo').click()
  await expect(tile(page, 'linkIn1')).toBeVisible()

  await button(page, 'Save draft*').click()
  await expect(button(page, 'Save draft')).toBeVisible()
  const expected = [
    'start.main check.main', 'check.false linkOut1.main', 'linkOut1.main linkIn1.main', 'linkIn1.main merge.input2',
    'check.true merge.input1', 'check.true other.main',
  ]
  const { flow: saved } = await flows.getFlow({ id: flow.id }, caller)
  expect(wires(saved?.edges)).toEqual(expected)

  await page.reload()
  await tile(page, 'linkOut1').focus()
  await page.keyboard.press('Enter')
  await button(page, 'Go to node Link In (linkIn1)').press('Enter')
  await expect(tile(page, 'linkIn1')).toBeFocused()
  await expect(page.locator('aside header small')).toContainText('linkIn1')
  await expect(pairs(page)).toHaveCount(1)
  await button(page, 'Go to node Link Out (linkOut1)').press('Enter')
  await expect(tile(page, 'linkOut1')).toBeFocused()
  await expect(button(page, 'Undo')).toBeDisabled()
  await expect(button(page, 'Save draft')).toBeVisible()

  const { bundleJson } = await versions.exportBundle({ flowIds: [flow.id] }, caller)
  // A tenant holds each exported flow once. A new key makes this a second flow.
  const bundle = JSON.parse(bundleJson) as { flows: { key: string }[] }
  bundle.flows[0].key = crypto.randomUUID()
  const { flowIds: [copyId] } = await versions.importBundle({ bundleJson: JSON.stringify(bundle) }, caller)
  const { flow: copy } = await flows.getFlow({ id: copyId }, caller)
  expect(wires(copy?.edges)).toEqual(expected)

  const viewer = { email: `links-${crypto.randomUUID()}@example.test`, password: 'links-viewer-password' }
  const invite = await team.invite({ email: viewer.email, role: 'viewer' }, caller)
  await team.redeemInvitation({ token: invite.token, displayName: 'Viewer', password: viewer.password })
  const context = await browser.newContext({ baseURL })
  const view = await context.newPage()
  await open(view, flow.id, viewer)
  await tile(view, 'linkIn1').dblclick()
  await expect(button(view, 'Choose sources…')).toHaveCount(0)
  await button(view, 'Go to node Link Out (linkOut1)').click()
  await expect(tile(view, 'linkOut1')).toBeFocused()
  await expect(pairs(view)).toHaveCount(1)
  await context.close()
})

test('pick peers, recover from an unpaired end and refuse a cycle', async ({ page, baseURL }) => {
  const { caller, flows } = await setup(baseURL)
  test.setTimeout(90_000)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Link pickers',
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'stock', type: 'core.linkOut', name: 'Out of stock', x: 260 },
      { id: 'address', type: 'core.linkOut', name: 'Bad address', x: 260, y: 260 },
      { id: 'rejected', type: 'core.linkIn', name: 'Rejected', x: 700 },
      { id: 'again', type: 'core.linkIn', name: 'Rejected', x: 700, y: 260 },
      { id: 'step', type: 'core.noop', x: 960, y: 260 },
      { id: 'back', type: 'core.linkOut', name: 'Back', x: 1220, y: 260 },
      { id: 'end', type: 'core.linkIn', name: 'End', x: 1500 },
    ],
    edges: [
      { from: 'start', to: 'stock' }, { from: 'start', to: 'address' }, { from: 'stock', to: 'rejected' },
      { from: 'address', to: 'again' }, { from: 'again', to: 'step' }, { from: 'step', to: 'back' }, { from: 'back', to: 'end' },
    ],
  } }, caller)
  if (!flow) throw Error('Missing flow')
  await open(page, flow.id)
  const edges = async () => wires((await flows.getFlow({ id: flow.id }, caller)).flow?.edges)

  await tile(page, 'stock').dblclick()
  await button(page, 'Choose destinations…').click()
  const dialog = page.getByRole('dialog', { name: 'Destinations of Out of stock' })
  await dialog.getByRole('searchbox').fill('rejected')
  // Both share a name, so the ID tells them apart.
  await expect(dialog.getByRole('checkbox')).toHaveCount(2)
  await dialog.getByRole('checkbox', { name: 'Rejected again' }).check()
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  await expect(button(page, 'Undo')).toBeDisabled()
  await button(page, 'Choose destinations…').click()
  await dialog.getByRole('checkbox', { name: 'Rejected again' }).check()
  await dialog.getByRole('button', { name: 'Apply' }).click()
  await expect(tile(page, 'stock')).toContainText('→ 2 destinations')
  await expect(pairs(page)).toHaveCount(2)
  await button(page, 'Undo').click()
  await expect(tile(page, 'stock')).toContainText('→ 1 destination')
  await expect(button(page, 'Undo')).toBeDisabled()

  await tile(page, 'back').dblclick()
  await button(page, 'Choose destinations…').click()
  const own = page.getByRole('dialog', { name: 'Destinations of Back' })
  await expect(own.getByRole('checkbox', { name: /^Rejected again/ })).toBeDisabled()
  await expect(own).toContainText('This would lead back to the same Link Out.')
  await own.getByRole('button', { name: 'Create Link In' }).click()
  await expect(tile(page, 'linkIn1')).toBeVisible()
  await expect(tile(page, 'back')).toContainText('→ 2 destinations')
  await button(page, 'Undo').click()
  await expect(tile(page, 'linkIn1')).toHaveCount(0)
  await expect(button(page, 'Undo')).toBeDisabled()

  await enableAutosave(page)
  const before = await edges()
  await tile(page, 'rejected').click()
  await page.keyboard.press('Delete')
  await expect(tile(page, 'rejected')).toHaveCount(0)
  await expect(tile(page, 'stock').getByRole('img', { name: /Link Out `stock` needs at least one/ })).toBeVisible()
  await expect(page.getByText('Link Out `stock` needs at least one Link In destination.').first()).toBeVisible({ timeout: 15_000 })
  expect(await edges()).toEqual(before)
  await tile(page, 'stock').dblclick()
  await button(page, 'Choose destinations…').click()
  await dialog.getByRole('checkbox', { name: 'Rejected again' }).check()
  await dialog.getByRole('button', { name: 'Apply' }).click()
  // An open panel holds autosave back.
  await page.locator('aside header').getByRole('button', { name: 'Close', exact: true }).click()
  // Autosave tries again at most every 30 seconds.
  await expect.poll(edges, { timeout: 45_000 }).toContain('stock.main again.main')
})

test('the API rejects every broken pairing without a new revision', async ({ baseURL }) => {
  const { caller, flows } = await setup(baseURL)
  const nodes = [
    { id: 'start', type: 'trigger.start' }, { id: 'out', type: 'core.linkOut' }, { id: 'in', type: 'core.linkIn' },
    { id: 'step', type: 'core.noop' }, { id: 'loop', type: 'core.loop' },
  ]
  const edges = [{ from: 'start', to: 'out' }, { from: 'out', to: 'in' }, { from: 'in', to: 'step' }]
  const { flow } = await flows.saveFlow({ flow: { name: 'Links over the API', nodes, edges } }, caller)
  if (!flow) throw Error('Missing flow')
  for (const [broken, message] of [
    [[...edges, { from: 'step', to: 'out' }], /Link Out `out` leads back to itself through Link In `in`/],
    [[edges[0]], /Link Out `out` needs at least one Link In destination/],
    [[...edges, { from: 'out', to: 'in' }], /duplicate/],
    [[...edges, { from: 'out', to: 'loop' }], /Link Out `out` can only connect to a Link In/],
    [[...edges, { from: 'start', to: 'in' }], /Link In `in` only accepts a Link Out/],
    [[{ from: 'start', to: 'loop' }, { from: 'loop', fromPort: 'body', to: 'out' }, { from: 'start', to: 'out' }, edges[1]], /private main-port chain/],
  ] as const) {
    await expect(flows.saveFlow({ expectedDraftVersion: flow.draftVersion, flow: { id: flow.id, name: flow.name, nodes, edges: [...broken] } }, caller)).rejects.toThrow(message)
  }
  const { flow: current } = await flows.getFlow({ id: flow.id }, caller)
  expect(current?.draftVersion).toBe(flow.draftVersion)
})

test('the smoke example combines both checks and shows each step', async ({ page, baseURL }) => {
  const { caller, versions } = await setup(baseURL)
  const bundleJson = readFileSync(join(import.meta.dirname, '../../examples/node-smoke-tests/76-link-in-and-link-out.json'), 'utf8')
  const { flowIds: [id] } = await versions.importBundle({ bundleJson }, caller)
  await open(page, id)
  await button(page, 'Execute').click()
  for (const [step, count] of [['outOfStock', 1], ['badAddress', 1], ['rejected', 2], ['log', 2], ['purchasing', 1], ['notify', 1]] as const) {
    await expect(tile(page, step).locator('.run-badge')).toHaveText(String(count), { timeout: 15_000 })
  }
  await tile(page, 'rejected').click()
  await expect(pairs(page)).toHaveCount(2)
  await expect(pairs(page).first()).toContainText('1 item')
  await page.screenshot({ path: test.info().outputPath('links.png') })
})
