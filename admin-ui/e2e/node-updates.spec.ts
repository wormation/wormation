import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

test('find an outdated node, update its draft and publish it', async ({ baseURL, page }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)

  // The plugin fixture is only built with E2E_PLUGIN_DETAILS=1.
  const plugins = createClient(PluginService, transport)
  const kinds: string[] = []
  if (process.env.E2E_PLUGIN_DETAILS === '1') {
    const component = readFileSync(join(process.env.E2E_RUNTIME!, 'network.wasm'))
    for (const version of ['1.0.0', '2.0.0']) {
      const hosts = ['api.example.test']
      const { plugin } = await plugins.uploadPlugin({
        component, manifestJson: JSON.stringify({ id: 'updates', version, kinds: ['example.hello'], hosts }),
      }, caller)
      await plugins.setPluginActivation({ package: 'updates', version, enabled: true, hosts }, caller)
      kinds.push(plugin!.kinds[0]!)
    }
  }
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Node updates fixture',
    nodes: [
      { id: 'start', type: 'trigger.start', x: 100, y: 120, configJson: '{}' },
      { id: 'fields', name: 'Prepare order', type: 'core.set', behaviorVersion: 1, x: 400, y: 120, configJson: '{}' },
      ...kinds.slice(0, 1).map(type => ({ id: 'hello', name: 'Greet customer', type, x: 700, y: 120, configJson: '{"greeting":"Welcome"}' })),
    ],
    edges: [{ from: 'start', to: 'fields' }, ...kinds.length ? [{ from: 'fields', to: 'hello' }] : []],
  } }, caller)
  if (!flow) throw new Error('Missing saved flow')
  const published = await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
  if (kinds.length) {
    const graph = (await flows.getDataFlowMap({ flowId: flow.id }, caller)).flows[0]
    expect(graph?.contacts).toMatchObject([{
      nodeId: 'hello', role: 'unknown', operation: 'Uses',
      plugin: { source: 'installed', package: 'updates', version: '1.0.0', exportName: 'example.hello', status: 'available' },
    }])
    expect(graph?.steps.find(s => s.id === 'hello')?.plugin).toEqual(graph?.contacts[0]?.plugin)
  }

  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('link', { name: 'Overview', exact: true }).click()
  if (kinds.length) {
    await page.getByRole('navigation', { name: 'Flow overview' }).getByRole('link', { name: 'Data Flow Map' }).click()
    await page.getByRole('checkbox', { name: 'Plugins only' }).check()
    await page.getByRole('searchbox', { name: 'Search flows or systems' }).fill('example.hello')
    await expect(page).toHaveURL(/q=example\.hello/)
    const connections = page.getByRole('region', { name: 'Connections' })
    const item = connections.getByRole('listitem').filter({ hasText: 'Plugin · updates' })
    await expect(item).toContainText('example.hello · 1.0.0')
    await item.getByRole('button', { name: 'Uses' }).click()
    await expect(page.getByRole('region', { name: 'Selection' })).toContainText('Greet customer')
  }
  await page.getByRole('navigation', { name: 'Flow overview' }).getByRole('link', { name: 'Node updates' }).click()
  await expect(page).toHaveTitle('Node updates · Wormation')
  await page.getByRole('searchbox', { name: 'Search outdated nodes by flow or node' }).fill('node updates fixture')
  await expect(page).toHaveURL('/flows/updates?q=node+updates+fixture')
  const nodes = page.getByRole('list', { name: 'Outdated nodes in Node updates fixture' }).getByRole('listitem')
  await expect(nodes).toHaveCount(1 + Math.min(kinds.length, 1))
  const fields = nodes.filter({ hasText: 'Prepare order' })
  await expect(fields).toContainText('Draft and published')
  if (kinds.length) await expect(nodes.filter({ hasText: 'Greet customer' })).toContainText('2.0.0')

  const review = fields.getByRole('link', { name: 'Review update: Prepare order in Node updates fixture' })
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const width of [375, 1280]) {
      await page.setViewportSize({ width, height: 900 })
      await expect(review).toBeVisible()
      await page.evaluate(() => Promise.allSettled(document.getAnimations().map(({ finished }) => finished)))
      expect(await page.evaluate(() => [...document.querySelectorAll('*')]
        .filter(({ scrollWidth, clientWidth }) => scrollWidth > clientWidth + 1)
        .some(node => ['auto', 'scroll'].includes(getComputedStyle(node).overflowX)))).toBe(false)
      if (process.env.UPDATES_SCREENSHOTS) {
        await page.waitForTimeout(500)
        await page.screenshot({ path: `${process.env.UPDATES_SCREENSHOTS}/${colorScheme}-${width}.png` })
      }
    }
  }

  await review.focus()
  await page.keyboard.press('Enter')
  await page.getByRole('button', { name: 'Preview upgrade to v2' }).click()
  await page.getByRole('button', { name: 'Upgrade draft' }).click()
  const draft = async () => (await flows.getFlow({ id: flow.id }, caller)).flow
  await expect(async () => {
    const save = page.getByRole('button', { name: /^Save draft/ })
    if (await save.isEnabled()) await save.click()
    expect((await draft())?.nodes.find(({ id }) => id === 'fields')?.behaviorVersion).toBe(2)
  }).toPass()

  await page.goBack()
  await expect(page).toHaveURL('/flows/updates?q=node+updates+fixture')
  await expect(fields).toContainText('Publish to apply')
  await expect(fields.getByRole('link', { name: /^Open flow/ })).toBeVisible()
  await versions.publishFlow({
    flowId: flow.id, expectedDraftVersion: (await draft())?.draftVersion, expectedPublishedVersion: published.flow?.publishedVersion,
  }, caller)
  await page.getByRole('button', { name: 'Refresh', exact: true }).click()
  await expect(fields).toHaveCount(0)
})
