import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { chooseFlowAction } from './flowActions'
import { createTestTransport } from './transport'

const credentials = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const tile = (page: Page, id: string) => page.locator(`.vue-flow__node[data-id="${id}"]`)
const action = (page: Page) => page.getByRole('menuitem', { name: /Replace node/ })
const search = (page: Page) => page.getByRole('combobox', { name: 'Search nodes' })
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })

async function setup(baseURL?: string) {
  const transport = createTestTransport(baseURL ?? '')
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login(credentials)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  return { caller, auth, flows: createClient(FlowService, transport), plugins: createClient(PluginService, transport) }
}

async function open(page: Page, id: string) {
  await page.goto(`/flows/${id}`)
  await page.getByLabel('Email', { exact: true }).fill(credentials.email)
  await page.getByLabel('Password', { exact: true }).fill(credentials.password)
  await button(page, 'Sign in').click()
  await expect(tile(page, 'start')).toBeVisible()
}

async function pick(page: Page, id: string, label: string) {
  await tile(page, id).click({ button: 'right' })
  await action(page).click()
  await expect(search(page)).toBeFocused()
  await search(page).fill(label)
  await search(page).press('Enter')
}

async function save(page: Page) {
  await button(page, 'Save draft*').click()
  await expect(button(page, 'Save draft')).toBeVisible()
  await page.reload()
  await expect(tile(page, 'start')).toBeVisible()
}

test('a concurrent edit cancels a pending port lookup', async ({ page, baseURL }) => {
  const { caller, flows } = await setup(baseURL)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Concurrent replacement', nodes: [{ id: 'start', type: 'trigger.start' },
      { id: 'step', type: 'core.noop', x: 260 }], edges: [{ from: 'start', to: 'step' }],
  } }, caller)
  if (!flow) throw Error('Missing flow')
  await open(page, flow.id)
  await page.route('**/wormation.v1.FlowService/InspectNodePorts', async route => {
    const response = await route.fetch()
    await flows.saveFlow({ expectedDraftVersion: flow.draftVersion, flow: {
      ...flow, nodes: flow.nodes.map(n => n.id === 'step' ? { ...n, name: 'Peer edit' } : n),
    } }, caller)
    await expect(tile(page, 'step')).toContainText('Peer edit', { timeout: 10000 })
    await route.fulfill({ response })
  })
  await pick(page, 'step', 'Internal Table')
  await expect(page.getByText('The draft changed. Choose a replacement again.')).toBeVisible({ timeout: 12000 })
  await expect(tile(page, 'step')).toContainText('Peer edit')
  await expect(button(page, 'Undo')).toBeDisabled()
})

test('keyboard replacement preserves references, matches one MCP patch and runs in the draft', async ({ page, baseURL }) => {
  const { caller, flows, auth } = await setup(baseURL)
  const reference = "{{ $('a').item.value }}"
  const draft = {
    nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'a', type: 'core.noop', name: 'Old step', disabled: true, settings: { retry: { maxAttempts: 2 } }, x: 260 },
      { id: 'b', type: 'core.set', x: 530, configJson: JSON.stringify({ assignments: [{ name: 'copy', value: reference }] }) },
    ], edges: [{ from: 'start', to: 'a' }, { from: 'a', to: 'b' }],
  }
  const { flow } = await flows.saveFlow({ flow: { ...draft, name: 'Replace in editor' } }, caller)
  const { flow: twin } = await flows.saveFlow({ flow: { ...draft, name: 'Replace over MCP' } }, caller)
  if (!flow || !twin) throw Error('Missing flows')
  await page.emulateMedia({ colorScheme: 'light' })
  await open(page, flow.id)
  await tile(page, 'b').click()
  await tile(page, 'a').click({ modifiers: ['Shift'] })
  await tile(page, 'a').getByRole('button', { name: 'Node actions' }).press('Enter')
  await action(page).press('Enter')
  await expect(search(page)).toBeFocused()
  await expect(page.getByText('Replace Old step', { exact: true })).toBeVisible()
  await expect(page.getByText('The new node starts empty.')).toBeVisible()
  await search(page).press('Escape')
  await expect(page.getByRole('region', { name: 'Flow canvas' })).toBeFocused()
  await expect(button(page, 'Undo')).toBeDisabled()
  await tile(page, 'a').getByRole('button', { name: 'Node actions' }).press('Enter')
  await action(page).press('Enter')
  await page.keyboard.type('Limit')
  await page.keyboard.press('Enter')
  await expect(tile(page, 'a')).toContainText('Limit')
  await expect(page.locator('.vue-flow__edge')).toHaveCount(2)
  await button(page, 'Undo').click()
  await expect(tile(page, 'a')).toContainText('Old step')
  await expect(button(page, 'Undo')).toBeDisabled()
  await button(page, 'Redo').click()
  await expect(tile(page, 'a')).toContainText('Limit')
  await tile(page, 'a').dblclick()
  await page.getByLabel('Maximum items', { exact: true }).fill('2')
  await chooseFlowAction(page, 'Run input…')
  const input = page.getByRole('dialog', { name: 'Run input' })
  await input.getByLabel('Run input JSON').fill('{"value":"kept"}')
  await input.getByRole('button', { name: 'Execute', exact: true }).click()
  await expect(tile(page, 'b').getByRole('img', { name: 'succeeded' })).toBeVisible()
  await save(page)
  await expect(tile(page, 'a')).toContainText('Limit')
  const { flow: saved } = await flows.getFlow({ id: flow.id }, caller)
  expect(saved?.nodes.find(n => n.id === 'b')?.configJson).toContain(reference)
  const step = saved?.nodes.find(n => n.id === 'a')
  expect(step).toMatchObject({ type: 'core.limit', disabled: false, name: '', x: 260, y: 0 })
  expect(step?.settings?.retry).toBeUndefined()
  expect(JSON.parse(step?.configJson ?? '{}')).toMatchObject({ count: 2 })
  const issued = await auth.issueApiToken({ name: 'Replace', scopes: ['flows:read', 'flows:write'] }, caller)
  const response = await page.request.post('/mcp', {
    headers: { Authorization: `Bearer ${issued.token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
    data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'patch_flow', arguments: {
      id: twin.id, expected_draft_version: Number(twin.draftVersion), operations: [
        { op: 'remove_node', node: 'a' },
        { op: 'add_node', id: 'a', type: 'core.limit', config: { count: 2 }, position: { x: 260, y: 0 } },
        ...draft.edges.map(edge => ({ op: 'connect', ...edge })),
      ],
    } } },
  })
  expect(await response.json()).toMatchObject({ result: { structuredContent: { id: twin.id } } })
  const { flow: patched } = await flows.getFlow({ id: twin.id }, caller)
  expect(patched?.nodes.sort((a, b) => a.id.localeCompare(b.id))).toEqual(saved?.nodes.sort((a, b) => a.id.localeCompare(b.id)))
  expect(patched?.edges).toEqual(saved?.edges)
})

test('replace the last trigger and pagination source, with cancel, undo and a paused run', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED !== '1', 'Requires loop v2')
  const { caller, flows } = await setup(baseURL)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Replace source',
    nodes: [
      { id: 'start', type: 'trigger.cron', configJson: '{"expression":"0 9 * * *"}' },
      { id: 'pages', type: 'core.loop', x: 260, behaviorVersion: 2, configJson: JSON.stringify({
        mode: 'pagination', source: 'read', port: 'main', target: 'query.after',
        condition: '{{ $json.body.more }}', nextValue: '{{ $json.body.after }}',
      }) },
      { id: 'read', type: 'core.http', x: 300, y: 66, configJson: JSON.stringify({
        url: 'https://example.test', query: [{ name: 'after', value: 'A' }],
      }) },
    ], edges: [{ from: 'start', to: 'pages' }, { from: 'pages', fromPort: 'body', to: 'read' }],
  } }, caller)
  if (!flow) throw Error('Missing loop')
  await page.emulateMedia({ colorScheme: 'dark' })
  await open(page, flow.id)
  await expect(page.locator('html')).toHaveClass(/\bdark\b/)
  await pick(page, 'start', 'Start')
  await expect(tile(page, 'start')).toContainText('Start')
  await page.keyboard.press('Escape')
  await pick(page, 'read', 'Limit')
  const dialog = page.getByRole('alertdialog')
  await expect(dialog).toContainText('switches to For each')
  await dialog.getByText('Cancel').click()
  await expect(tile(page, 'read')).toContainText('HTTP Request')
  await pick(page, 'read', 'Limit')
  await dialog.getByText('Replace node', { exact: true }).click()
  await expect(tile(page, 'read')).toContainText('Limit')
  await page.keyboard.press('Escape')
  await button(page, 'Undo').click()
  await expect(tile(page, 'read')).toContainText('HTTP Request')
  await button(page, 'Redo').click()
  await save(page)
  const { flow: saved } = await flows.getFlow({ id: flow.id }, caller)
  expect(saved?.nodes.find(n => n.id === 'start')?.type).toBe('trigger.start')
  expect(saved?.nodes.find(n => n.id === 'pages')?.configJson).toContain('forEach')
  expect(saved?.edges).toEqual(flow.edges)
  await tile(page, 'start').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Set breakpoint' }).click()
  await button(page, 'Execute').click()
  await expect(button(page, 'Continue')).toBeVisible()
  await tile(page, 'start').click({ button: 'right' })
  await expect(action(page)).toBeDisabled()
  await expect(action(page)).toContainText('Wait for the run')
  await page.keyboard.press('Escape')
  await button(page, 'Continue').click()
  await expect(tile(page, 'pages')).toContainText('succeeded')
})

test('replace a pinned plugin step after reviewing the lost output', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_PLUGIN_DETAILS !== '1', 'Requires the plugin fixture')
  const { caller, flows, plugins } = await setup(baseURL)
  const hosts = ['api.example.test']
  const { plugin } = await plugins.uploadPlugin({
    component: readFileSync(join(process.env.E2E_RUNTIME ?? '', 'network.wasm')),
    manifestJson: JSON.stringify({ id: 'replace', version: '1.0.0', kinds: ['example.hello'], hosts }),
  }, caller)
  if (!plugin?.kinds[0]) throw Error('Missing plugin')
  await plugins.setPluginActivation({ package: plugin.package, version: '1.0.0', enabled: true, hosts }, caller)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Replace plugin', nodes: [{ id: 'start', type: 'trigger.start' },
      { id: 'hello', type: plugin.kinds[0], x: 260, configJson: '{"greeting":"Hello"}', pinDataJson: '{"main":[{}]}' }],
    edges: [{ from: 'start', to: 'hello' }],
  } }, caller)
  if (!flow) throw Error('Missing plugin flow')
  await open(page, flow.id)
  await pick(page, 'hello', 'Limit')
  await expect(page.getByRole('alertdialog')).toContainText('Pinned output: main')
  await button(page, 'Replace node').click()
  await button(page, 'Execute').click()
  await expect(tile(page, 'hello').getByRole('img', { name: 'succeeded' })).toBeVisible()
  await save(page)
  expect((await flows.getFlow({ id: flow.id }, caller)).flow?.nodes[1]).toMatchObject({ type: 'core.limit', pinDataJson: '' })
})
