import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { appearanceStorageKey } from '../src/appearance/preferences'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

test('Data Flow Map distinguishes directory plugins from the built-in Code component', async ({ baseURL, request }) => {
  test.skip(!process.env.E2E_PLUGIN_DIR || !process.env.E2E_CODE_COMPONENT, 'Build just plugin-example and plugin-code and set E2E_PLUGIN_DIR and E2E_CODE_COMPONENT')
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Directory plugin fixture',
    nodes: [
      { id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'script', type: 'core.code', configJson: '{"mode":"all","source":"return items;"}' },
      { id: 'hello', type: 'example.hello', configJson: '{"greeting":"private greeting"}' },
    ],
    edges: [{ from: 'start', to: 'script' }, { from: 'script', to: 'hello' }],
  } }, caller)
  if (!flow) throw new Error('Missing directory flow')
  await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
  const graph = (await flows.getDataFlowMap({ flowId: flow.id }, caller)).flows[0]
  expect(graph?.steps.find(s => s.id === 'script')?.plugin).toBeUndefined()
  expect(graph?.contacts).toMatchObject([{
    nodeId: 'hello', role: 'unknown',
    plugin: { source: 'directory', exportName: 'example.hello', package: '', version: '', status: 'available' },
  }])
  const grant = await auth.issueApiToken({ name: 'Directory map reader', scopes: ['flows:read'] }, caller)
  try {
    const response = await request.post('/mcp', {
      headers: {
        Authorization: `Bearer ${grant.token}`, Accept: 'application/json, text/event-stream',
        'MCP-Protocol-Version': '2025-11-25',
      },
      data: { jsonrpc: '2.0', id: 1, method: 'tools/call',
        params: { name: 'get_data_flow_map', arguments: { flow_id: flow.id } } },
    })
    const body: unknown = await response.json()
    expect(body).toMatchObject({ result: { structuredContent: { flows: [{
      id: flow.id, contacts: [{ node_id: 'hello', role: 'unknown', plugin: { source: 'directory', export_name: 'example.hello' } }],
    }] } } })
    expect(JSON.stringify(body)).not.toContain('private greeting')
    expect(JSON.stringify(body)).not.toContain('return items;')
  } finally {
    await auth.revokeApiToken({ id: grant.metadata?.id }, caller)
  }
})

test('Data Flow Map connects published flows and opens a contributing node', async ({ baseURL, browser, page }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const credentials = createClient(CredentialService, transport)
  const fields = { host: '127.0.0.1', port: '1', database: 'orders', username: 'fixture', password: 'map-secret' }
  const { credential } = await credentials.createCredential({
    name: 'Map warehouse', type: 'postgres', fields,
  }, caller)
  if (!credential) throw new Error('Missing credential')
  const broker = await credentials.createCredential({ name: 'Orders', type: 'mqtt', fields: { host: '127.0.0.1', port: '1' } }, caller)
  const server = { host: fields.host, port: fields.port, username: fields.username, password: fields.password }
  const partner = await credentials.createCredential({ name: 'Partner', type: 'sftp', fields: server }, caller)
  const mail = await credentials.createCredential({ name: 'Operations', type: 'smtp', fields: { ...server, tls: 'implicit' } }, caller)
  const ids = new Map<string, string>()
  for (const operation of ['select', 'insert']) {
    const config = { credential: credential.id, operation, namespace: 'public', relation: 'orders',
      ...(operation === 'insert' ? { values: '{{ $json }}' } : {}) }
    const { flow } = await flows.saveFlow({ flow: {
      name: `Map fixture ${operation}`,
      nodes: [
        operation === 'insert'
          ? { id: 'start', type: 'trigger.mqtt', configJson: JSON.stringify({ credential: broker.credential?.id, topic: 'orders' }) }
          : { id: 'start', type: 'trigger.start', configJson: '{}' },
        { id: 'warehouse', name: `Warehouse ${operation}`, type: 'integration.postgres', x: 290, configJson: JSON.stringify(config) },
        ...operation === 'select' ? [
          { id: 'check', type: 'core.if', x: 580, configJson: JSON.stringify({ conditions: { conditions: [{ left: '{{ $json.ok }}', operator: 'booleanIsTrue' }] } }) },
          { id: 'upload', type: 'integration.sftp', x: 870, configJson: JSON.stringify({ credential: partner.credential?.id, operation: 'upload', path: '/orders' }) },
          { id: 'mail', type: 'integration.smtp', x: 870, y: 180, configJson: JSON.stringify({
            credential: mail.credential?.id, from: 'shop@example.invalid', to: 'ops@example.invalid', subject: 'Issue', text: 'Check orders',
          }) },
        ] : [],
      ],
      edges: [{ from: 'start', to: 'warehouse' }, ...operation === 'select' ? [
        { from: 'warehouse', to: 'check' }, { from: 'check', fromPort: 'true', to: 'upload' },
        { from: 'check', fromPort: 'false', to: 'mail' },
      ] : []],
    } }, caller)
    if (!flow) throw new Error('Missing flow')
    ids.set(operation, flow.id)
    await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
  }
  const names = new Set<string>()
  let cursor = ''
  do {
    const response = await flows.getDataFlowMap({ search: 'Map fixture', includeConnections: true, includeRoutes: true, cursor }, caller)
    expect(response.routesIncluded).toBe(true)
    for (const row of response.flows) {
      expect(row.steps).toHaveLength(0)
      expect(row.wires).toHaveLength(0)
      expect(row.routes.map(r => [r.fromNodeId, r.toNodeId, r.directed])).toEqual(row.id === ids.get('select')
        ? [['warehouse', 'upload', true], ['warehouse', 'mail', true]] : [['start', 'warehouse', true]])
    }
    for (const row of response.flows) for (const contact of row.contacts) {
      if (contact.nodeId !== 'warehouse') continue
      expect(contact.systemName).toContain('Map warehouse')
      expect(contact.systemName).not.toContain(credential.id)
      names.add(contact.systemKey)
    }
    cursor = response.nextCursor
  } while (cursor)
  expect(names.size).toBe(1)
  const flowId = ids.get('select')
  if (!flowId) throw new Error('Missing select flow')
  const safe = await flows.getDataFlowMap({ flowId }, caller)
  expect(safe.flows[0]?.contacts[0]?.systemName).toBe('PostgreSQL')
  const grant = await auth.issueApiToken({ name: 'Map reader', scopes: ['flows:read', 'credentials:read'] }, caller)
  try {
    const response = await page.request.post('/mcp', {
      headers: {
        Authorization: `Bearer ${grant.token}`,
        Accept: 'application/json, text/event-stream',
        'MCP-Protocol-Version': '2025-11-25',
      },
      data: { jsonrpc: '2.0', id: 1, method: 'tools/call',
        params: { name: 'get_data_flow_map', arguments: { flow_id: flowId, include_connections: true, include_routes: true } } },
    })
    const body: unknown = await response.json()
    expect(body).toMatchObject({ result: { structuredContent: { flows: [{
      id: flowId, routes: [{ from_node_id: 'warehouse', to_node_id: 'upload', directed: true },
        { from_node_id: 'warehouse', to_node_id: 'mail', directed: true }],
      contacts: [{ system_key: [...names][0], role: 'read', node_id: 'warehouse', basis: 'endpoint',
        connection_name: 'Map warehouse', resource_name: 'public.orders', resource_kind: 'table' },
        { role: 'write', operation: 'Upload' }, { role: 'write', operation: 'Send' }],
    }] } } })
    expect(JSON.stringify(body)).not.toContain('map-secret')
    expect(JSON.stringify(body)).not.toContain(credential.id)
    expect(JSON.stringify(body)).not.toContain('"fixture"')
  } finally {
    await auth.revokeApiToken({ id: grant.metadata?.id }, caller)
  }
  await credentials.updateCredential({ id: credential.id, name: 'Map distribution centre', expectedUpdatedAt: credential.updatedAt, fields }, caller)
  const renamed = await flows.getDataFlowMap({ flowId, includeConnections: true }, caller)
  expect(renamed.flows[0]?.contacts[0]?.systemKey).toBe([...names][0])
  expect(renamed.flows[0]?.contacts[0]?.systemName).toContain('Map distribution centre')
  const restricted = await auth.issueApiToken({ name: 'Map without credentials', scopes: ['flows:read'] }, caller)
  try {
    const reader = { headers: { Authorization: `Bearer ${restricted.token}` } }
    await expect(flows.getDataFlowMap({ flowId, includeConnections: true }, reader)).rejects.toThrow('credentials:read')
    const result = await flows.getDataFlowMap({ flowId }, reader)
    expect(result.flows[0]?.contacts[0]?.systemKey).not.toBe([...names][0])
    let cursor = ''
    do {
      const hidden = await flows.getDataFlowMap({ search: 'Map distribution centre', cursor }, reader)
      expect(hidden.flows).toHaveLength(0)
      cursor = hidden.nextCursor
    } while (cursor)
  } finally {
    await auth.revokeApiToken({ id: restricted.metadata?.id }, caller)
  }
  const extra: string[] = []
  for (let i = 0; i < 14; i++) {
    const { flow } = await flows.saveFlow({ flow: {
      name: `Batch import ${i + 1}`,
      nodes: [
        { id: 'start', type: 'trigger.start', configJson: '{}' },
        { id: 'api', type: 'core.http', configJson: JSON.stringify({ url: `https://partner-${i}.example.test/orders` }) },
      ],
      edges: [{ from: 'start', to: 'api' }],
    } }, caller)
    if (!flow) throw new Error('Missing batch flow')
    extra.push(flow.id)
    await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
  }
  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByRole('link', { name: 'Data Flow Map', exact: true })).toHaveCount(0)
  await page.getByRole('link', { name: 'Overview', exact: true }).click()
  await expect(page).toHaveURL(/\/flows\/health$/)
  await page.getByRole('link', { name: 'Data Flow Map', exact: true }).press('Enter')
  await expect(page).toHaveURL(/\/flows\/data-flow-map$/)
  // Shared systems is the default. Two flows use the warehouse.
  const sharedList = page.getByRole('region', { name: 'Shared systems' })
  const warehouseNode = page.locator(`.vue-flow__node[data-id="${[...names][0]}"]`)
  await page.getByRole('searchbox', { name: 'Search flows or systems' }).fill('Map distribution')
  await expect(sharedList.getByRole('listitem')).toHaveCount(1)
  await expect(page.locator('.map-card')).toHaveCount(3)
  await expect(page.locator('.vue-flow__edge-path')).toHaveCount(2)
  await expect(sharedList).toContainText('2 flows · 1 write · 1 read')
  await warehouseNode.press('Enter')
  await expect(page).toHaveURL(/system=/)
  await expect(sharedList).toContainText('Same table in 2 flows')
  await expect(page.locator('.map-endpoint')).toHaveCount(3)
  await expect.poll(() => page.locator('.map-panel').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  if (process.env.MAP_SCREENSHOTS) await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/shared.png` })
  if (process.env.MAP_SCREENSHOTS) {
    await page.emulateMedia({ colorScheme: 'dark' })
    await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/shared-dark.png`, animations: 'disabled' })
    await page.emulateMedia({ colorScheme: 'light' })
  }
  if (process.env.GUIDE_SCREENSHOTS || process.env.GUIDE_SCREENSHOT === 'data-flow-map') {
    await page.setViewportSize({ width: 1280, height: 720 })
    await page.mouse.move(0, 0)
    await page.locator('.map-workspace').screenshot({ path: 'public/help-screenshots/data-flow-map.png' })
  }
  await page.setViewportSize({ width: 375, height: 800 })
  await expect.poll(() => page.locator('.map-panel').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  await expect(warehouseNode).toBeVisible()
  if (process.env.MAP_SCREENSHOTS) await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/shared-mobile.png` })
  await page.setViewportSize({ width: 1280, height: 720 })
  await page.getByRole('button', { name: 'Full screen', exact: true }).click()
  await expect(sharedList).toContainText('Same table in 2 flows')
  await page.getByRole('button', { name: 'Exit full screen' }).click()
  // A viewer has no access to credentials, so the shared warehouse stays hidden.
  const email = 'map-viewer@example.test'
  const team = createClient(TeamService, transport)
  const invite = await team.invite({ email, role: 'viewer' }, caller)
  await team.redeemInvitation({ token: invite.token, displayName: 'Viewer', password: account.password })
  const viewer = { headers: { Authorization: `Bearer ${(await auth.login({ email, password: account.password })).token}` } }
  await expect(flows.getDataFlowMap({ includeConnections: true }, viewer)).rejects.toThrow('credentials:read')
  // Pages follow flow IDs, so a match can be on any page.
  const find = async (search: string) => {
    const found = []
    let cursor = ''
    do {
      const page = await flows.getDataFlowMap({ includeRoutes: true, search, cursor }, viewer)
      found.push(...page.flows)
      cursor = page.nextCursor
    } while (cursor)
    return found
  }
  const visible = (await find('Map fixture')).flatMap(f => f.contacts)
  expect(visible.length).toBeGreaterThan(0)
  for (const contact of visible) {
    expect(contact).toMatchObject({ connectionKey: '', connectionName: '' })
    expect([contact.endpoint, contact.resourceName].join()).not.toMatch(/127\.0\.0\.1:1|public\.orders/)
  }
  expect(await find('Map distribution centre')).toHaveLength(0)
  const guest = await browser.newPage()
  try {
    await guest.goto(new URL('/flows/data-flow-map', page.url()).href)
    await guest.getByLabel('Email', { exact: true }).fill(email)
    await guest.getByLabel('Password', { exact: true }).fill(account.password)
    await guest.getByRole('button', { name: 'Sign in', exact: true }).click()
    await expect(guest.getByText('Your role cannot view credentials.')).toBeVisible()
    await expect(guest.getByText('Map distribution centre')).toHaveCount(0)
  } finally {
    await guest.close()
  }
  await page.getByRole('button', { name: 'Reset filters' }).click()
  await page.getByRole('button', { name: 'Routes', exact: true }).click()
  await expect(page).toHaveURL(/view=routes/)
  await page.goto('/flows/data-flow-map?view=routes')
  const list = page.getByRole('region', { name: 'Connections' })
  const search = page.getByRole('searchbox', { name: 'Search flows or systems' })
  await search.fill('Batch import')
  await expect(page.getByRole('status').filter({ hasText: '14 flows' })).toContainText('14 systems')
  await expect(list.getByRole('listitem')).toHaveCount(28)
  await expect(page.getByRole('button', { name: 'Load more' })).toHaveCount(0)
  if (process.env.MAP_SCREENSHOTS) await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/batch.png` })
  const firstNode = page.locator('.map-card').first()
  const initialWidth = await firstNode.evaluate(el => el.getBoundingClientRect().width)
  await list.getByRole('button', { name: 'Request', exact: true }).first().click()
  await expect(page.locator('.map-endpoint')).toHaveCount(1)
  await expect.poll(() => firstNode.evaluate(el => el.getBoundingClientRect().width)).toBeGreaterThan(initialWidth)
  await expect(page.locator('.vue-flow__minimap-svg')).toBeVisible()
  await expect(page.locator('.vue-flow__minimap-svg')).not.toHaveAttribute('viewBox', /NaN/)
  await page.getByRole('button', { name: 'Close selection' }).click()
  await expect(page.locator('.map-endpoint')).toHaveCount(0)
  await expect.poll(() => firstNode.evaluate(el => el.getBoundingClientRect().width)).toBeCloseTo(initialWidth, 0)
  await page.getByRole('button', { name: 'Hide connections' }).click()
  await expect(list).toBeHidden()
  await page.getByRole('button', { name: 'Show connections' }).click()
  await search.fill('Map fixture')
  await expect(page).toHaveURL(/q=Map\+fixture/)
  await expect(list.getByRole('listitem')).toHaveCount(3)
  await expect(page.locator('.vue-flow__node')).toHaveCount(4)
  await expect(page.locator('.vue-flow__edge-path')).toHaveCount(3)
  await expect(list).toContainText('Orders')
  await list.getByRole('button').filter({ hasText: 'Partner' }).hover()
  await expect(page.locator('.map-preview')).toHaveCount(2)
  await list.getByRole('button').filter({ hasText: 'Partner' }).click()
  await expect(page.locator('.map-endpoint')).toHaveCount(2)
  const selectedRoute = page.getByRole('region', { name: 'Selection' })
  await expect(selectedRoute).toContainText('Warehouse select')
  if (process.env.MAP_SCREENSHOTS) await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/route.png` })
  await selectedRoute.getByRole('button').filter({ hasText: 'Map fixture select' }).click()
  await expect(page.locator('.map-card')).toHaveCount(3)
  await page.getByRole('button', { name: 'Show steps', exact: true }).press('Enter')
  await expect(page.locator('.map-card')).toHaveCount(5)
  await page.getByRole('button', { name: 'Systems only', exact: true }).press('Enter')
  await expect(page.locator('.map-card')).toHaveCount(3)
  await page.goBack()
  await page.goBack()
  await page.goBack()
  await expect(search).toHaveValue('Map fixture')
  await expect(page.locator('.map-card')).toHaveCount(4)
  await page.mouse.move(0, 0)
  await expect(page.locator('.map-preview')).toHaveCount(0)
  const map = page.locator('.map')
  for (const mode of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: mode === 'light' ? 'dark' : 'light' })
    await page.evaluate(({ key, mode }) => {
      const newValue = JSON.stringify({ mode })
      localStorage.setItem(key, newValue)
      window.dispatchEvent(new StorageEvent('storage', { storageArea: localStorage, key, newValue }))
    }, { key: appearanceStorageKey, mode })
    await expect(page.locator('html')).toHaveCSS('color-scheme', mode)
    await page.evaluate(() => Promise.allSettled(document.getAnimations().filter(a => a instanceof CSSTransition).map(a => a.finished)))
    if (process.env.MAP_SCREENSHOTS) await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/${mode}.png` })
    await expect(map.locator('.vue-flow')).toHaveCSS('color-scheme', mode)
    await expect(map.locator('.vue-flow__edge-textbg')).toHaveCount(0)
    const contrast = await map.evaluate(root => {
      const ctx = document.createElement('canvas').getContext('2d')
      if (!ctx) throw new Error('Missing canvas')
      function luminance(css: string) {
        if (!ctx) throw new Error('Missing canvas')
        ctx.clearRect(0, 0, 1, 1)
        ctx.fillStyle = css
        ctx.fillRect(0, 0, 1, 1)
        const [r, g, b, alpha] = ctx.getImageData(0, 0, 1, 1).data
        if (alpha !== 255) throw new Error(`Expected opaque color, got ${css}`)
        const linear = (v: number) => v <= 10 ? v / 3294.6 : ((v / 255 + 0.055) / 1.055) ** 2.4
        return linear(r) * 0.2126 + linear(g) * 0.7152 + linear(b) * 0.0722
      }
      function ratio(foreground: string, background: string) {
        const a = luminance(foreground)
        const b = luminance(background)
        return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)
      }
      const css = (selector: string) => {
        const item = root.querySelector(selector)
        if (!item) throw new Error(`Missing ${selector}`)
        return getComputedStyle(item)
      }
      const controls = css('.vue-flow__controls-button')
      return {
        text: ratio(css('.map-subtitle').color, css('.map-card').backgroundColor),
        node: ratio(css('.map-card').color, css('.map-card').backgroundColor),
        line: ratio(css('.vue-flow__edge-path').stroke, css('.vue-flow__background').backgroundColor),
        controls: ratio(controls.color, controls.backgroundColor),
      }
    })
    expect(contrast.text).toBeGreaterThanOrEqual(4.5)
    expect(contrast.node).toBeGreaterThanOrEqual(4.5)
    expect(contrast.line).toBeGreaterThanOrEqual(3)
    expect(contrast.controls).toBeGreaterThanOrEqual(3)
  }
  const enter = page.getByRole('button', { name: 'Full screen', exact: true })
  const exit = page.getByRole('button', { name: 'Exit full screen' })
  const normalHeight = await map.evaluate(el => el.clientHeight)
  await enter.click()
  await expect(exit).toBeVisible()
  await expect.poll(() => page.evaluate(() => !!document.fullscreenElement)).toBe(true)
  await expect.poll(() => map.evaluate(el => el.clientHeight)).toBeGreaterThan(normalHeight)
  await expect(page.getByRole('searchbox', { name: 'Search flows or systems' })).toHaveValue('Map fixture')
  if (process.env.MAP_SCREENSHOTS) await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/fullscreen.png` })
  await exit.click()
  await expect(enter).toBeVisible()
  await expect.poll(() => map.evaluate(el => el.clientHeight)).toBe(normalHeight)
  await page.locator(`.vue-flow__node[data-id="${[...names][0]}"]`).click()
  await expect(page).toHaveURL(/system=/)
  await expect(page.getByRole('button', { name: 'All flows', exact: true })).toBeInViewport()
  if (process.env.MAP_SCREENSHOTS) await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/focused.png` })
  await expect(list.getByRole('listitem')).toHaveCount(2)
  await expect(list.getByRole('button', { name: 'Upload' })).toHaveCount(0)
  await list.getByRole('button', { name: 'Select', exact: true }).click()
  const selection = page.getByRole('region', { name: 'Selection' })
  await expect(selection).toContainText('Warehouse select')
  await expect(selection).toContainText('start.main → warehouse.main')
  await selection.getByRole('button', { name: 'Show ports' }).click()
  await expect(selection).toContainText('start.main → warehouse.main')
  await enter.press('Enter')
  await expect(exit).toBeVisible()
  await expect(selection).toBeInViewport()
  if (process.env.MAP_SCREENSHOTS) await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/detail.png` })
  await page.keyboard.press('Escape')
  await expect(enter).toBeVisible()
  await expect(selection).toContainText('start.main → warehouse.main')
  await page.getByText('Steps and ports', { exact: false }).click()
  await expect(page.getByText('check · true → main · upload')).toBeVisible()
  await expect(page.getByText('check · false → main · mail')).toBeVisible()
  await page.reload()
  await expect(selection.getByRole('link', { name: 'Open node' })).toHaveAttribute('href', /focusNode=warehouse/)
  await page.setViewportSize({ width: 375, height: 800 })
  await page.getByRole('button', { name: 'All flows', exact: true }).click()
  await expect(page).toHaveURL(/\/flows\/data-flow-map\?view=routes$/)
  await search.fill('Map fixture')
  await expect(page.locator('.map-card')).toHaveCount(4)
  await expect(page.locator('.vue-flow__handle-bottom')).toHaveCount(4)
  await expect.poll(() => map.evaluate(root => {
    const controls = root.querySelector('.vue-flow__controls')?.getBoundingClientRect()
    return !!controls && [...root.querySelectorAll('.map-card')].every(card => card.getBoundingClientRect().bottom < controls.top)
  })).toBe(true)
  if (process.env.MAP_SCREENSHOTS) await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/mobile-route.png` })
  await search.clear()
  await expect(page).toHaveURL(/\/flows\/data-flow-map\?view=routes$/)
  await list.getByRole('button', { name: /System uses/ }).click()
  await expect(list.getByRole('listitem').filter({ hasText: 'Batch import' })).toHaveCount(28)
  await expect.poll(() => page.locator('.map-panel').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  if (process.env.MAP_SCREENSHOTS) await page.screenshot({ path: `${process.env.MAP_SCREENSHOTS}/mobile.png` })
  await page.getByRole('button', { name: /^Connections \(/ }).click()
  await expect(list).toBeInViewport()
  await page.getByRole('button', { name: 'Back to map' }).click()
  await map.getByRole('button', { name: 'Zoom to 100%' }).click()
  await expect.poll(() => firstNode.evaluate(el => el.getBoundingClientRect().width)).toBeCloseTo(256, 0)
  await page.evaluate(() => {
    Element.prototype.requestFullscreen = () => Promise.reject(new TypeError('Embedded frame'))
  })
  await enter.click()
  await expect(exit).toBeInViewport()
  await expect(page.locator('.map-panel')).toHaveCSS('position', 'fixed')
  await page.keyboard.press('Escape')
  await expect(enter).toBeVisible()
  for (const id of extra) await flows.archiveFlow({ id }, caller)
  await expect(page.getByRole('navigation', { name: 'Flow overview' }).getByRole('link', { name: 'Data Flow Map' })).toBeInViewport()

  const { credential: other } = await credentials.createCredential({ name: 'Map distribution centre', type: 'postgres', fields }, caller)
  if (!other) throw new Error('Missing second warehouse')
  const { flow: previous } = await flows.getFlow({ id: flowId }, caller)
  if (!previous) throw new Error('Missing original version')
  const { flow: edited } = await flows.saveFlow({
    flow: { ...previous, nodes: previous.nodes.map(node => node.id === 'warehouse' ? {
      ...node, configJson: JSON.stringify({ credential: other.id, operation: 'select', namespace: 'public', relation: 'orders' }),
    } : node) },
    expectedDraftVersion: previous.draftVersion,
  }, caller)
  if (!edited) throw new Error('Missing draft revision')
  const published = async () => (await flows.getDataFlowMap({ flowId, includeConnections: true }, caller)).flows[0]
  expect((await published())?.version).toBe(previous.publishedVersion)
  await versions.publishFlow({ flowId, expectedDraftVersion: edited.draftVersion, expectedPublishedVersion: previous.publishedVersion }, caller)
  const changed = await published()
  expect(changed?.version).toBe(edited.draftVersion)
  expect(changed?.contacts[0]?.systemName).toContain('Map distribution centre')
  // A second login for the same database is the same system.
  expect(changed?.contacts[0]?.connectionKey).not.toBe(renamed.flows[0]?.contacts[0]?.connectionKey)
  expect(changed?.contacts[0]?.systemKey).toBe([...names][0])
  const { flow: restored } = await versions.restoreVersion({ flowId, expectedDraftVersion: edited.draftVersion, version: previous.draftVersion }, caller)
  if (!restored) throw new Error('No restored draft')
  await versions.publishFlow({ flowId, expectedDraftVersion: restored.draftVersion, expectedPublishedVersion: edited.draftVersion }, caller)
  expect((await published())?.contacts[0]?.systemKey).toBe([...names][0])
})
