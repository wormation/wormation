import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

test('upgrade selected saved drafts, keep the old publication and retire only the unused source', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_PLUGIN_DETAILS !== '1', 'Set E2E_PLUGIN_DETAILS=1 to build the plugin fixture')
  const runtime = process.env.E2E_RUNTIME
  if (!baseURL || !runtime) throw new Error('Missing fixture')
  const component = readFileSync(join(runtime, 'network.wasm'))
  const transport = createTestTransport(baseURL)
  const login = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(login)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const plugins = createClient(PluginService, transport)
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const hosts = ['api.example.test']
  async function install(version: string) {
    const { plugin } = await plugins.uploadPlugin({
      component,
      manifestJson: JSON.stringify({ id: 'migrate', version, kinds: ['example.hello'], hosts }),
    }, caller)
    if (!plugin?.kinds[0]) throw new Error('Missing kind')
    await plugins.setPluginActivation({ package: plugin.package, version, enabled: true, hosts }, caller)
    return plugin.kinds[0]
  }
  const source = await install('1.0.0')
  const description = { text: 'Keep {{ $json.name }} literal.', display: 'icon' }
  const drafts = []
  for (const name of ['Morning', 'Evening']) {
    const { flow } = await flows.saveFlow({ flow: {
      name, enabled: name === 'Morning',
      nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' },
        { id: 'hello', type: source, name: 'Greeting', configJson: '{"greeting":"Welcome"}', description }],
      edges: [{ from: 'start', to: 'hello' }],
    } }, caller)
    if (!flow) throw new Error('Missing flow')
    drafts.push(flow)
  }
  const target = await install('2.0.0')
  await page.goto('/plugins')
  await page.getByLabel('Email', { exact: true }).fill(login.email)
  await page.getByLabel('Password', { exact: true }).fill(login.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const open = page.getByRole('button', { name: 'Upgrade assistant for migrate 1.0.0' })
  await open.click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText(/2 nodes across 2 flows/)).toBeVisible()
  await dialog.getByRole('button', { name: 'Nodes' }).first().click()
  await expect(dialog.getByText(/Greeting · hello/)).toBeVisible()
  await dialog.getByLabel('Select Morning').check()
  await dialog.getByLabel('Select Evening').check()
  await dialog.getByRole('button', { name: /Prepare migrations/ }).click()
  await expect(dialog.getByText(/2 of 2 drafts ready/)).toBeVisible()
  await dialog.getByRole('button', { name: /Apply to selected/ }).click()
  await expect(dialog.getByText(/Saved draft v2/)).toHaveCount(2)
  await dialog.getByRole('button', { name: 'Check removal' }).click()
  await expect(dialog.getByText('1 published node')).toBeVisible()
  await expect(dialog.getByRole('button', { name: /Remove unused|Force remove/ })).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Keep installed' }).click()
  for (const draft of drafts) {
    const { flow } = await flows.getFlow({ id: draft.id }, caller)
    expect(flow?.nodes[1]?.type).toBe(target)
    expect(flow?.nodes[1]?.description).toMatchObject(description)
    expect(JSON.parse(flow?.nodes[1]?.configJson || '{}')).not.toHaveProperty('description')
    expect(flow?.publishedVersion).toBe(draft.publishedVersion)
    if (flow?.publishedVersion) {
      await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion,
        expectedPublishedVersion: flow.publishedVersion }, caller)
    } else if (flow) {
      const { flow: restored } = await versions.restoreVersion({
        flowId: flow.id, version: draft.draftVersion, expectedDraftVersion: flow.draftVersion,
      }, caller)
      expect(restored?.nodes[1]?.type).toBe(source)
      expect(restored?.nodes[1]?.description).toMatchObject(description)
      await flows.archiveFlow({ id: flow.id }, caller)
      await open.click()
      await expect(dialog.getByLabel('Select Evening')).toBeDisabled()
      await expect(dialog.getByRole('link', { name: 'Archived' })).toBeVisible()
      await dialog.getByRole('button', { name: 'Keep installed' }).click()
      await flows.restoreArchivedFlow({ id: flow.id }, caller)
      await open.click()
      await dialog.getByLabel('Select Evening').check()
      await dialog.getByRole('button', { name: /Prepare migrations/ }).click()
      await expect(dialog.getByText(/1 of 1 drafts ready/)).toBeVisible()
      const { flow: current } = await flows.getFlow({ id: flow.id }, caller)
      if (!current) throw new Error('Missing restored draft')
      await flows.saveFlow({ flow: { ...current, name: 'Updated evening' }, expectedDraftVersion: current.draftVersion, supportsNodeDescriptions: true }, caller)
      await dialog.getByRole('button', { name: /Apply to selected/ }).click()
      await expect(dialog.getByText(/Conflict:/)).toBeVisible()
      await dialog.getByLabel('Select Updated evening').check()
      await dialog.getByRole('button', { name: /Prepare migrations/ }).click()
      await expect(dialog.getByText(/1 of 1 drafts ready/)).toBeVisible()
      await plugins.setPluginActivation({ package: 'migrate', version: '2.0.0', enabled: true, hosts: [] }, caller)
      await dialog.getByRole('button', { name: /Apply to selected/ }).click()
      await expect(dialog.getByText(/Conflict:.*upgrade changed/)).toBeVisible()
      expect((await flows.getFlow({ id: flow.id }, caller)).flow?.nodes[1]?.type).toBe(source)
      await dialog.getByLabel('Select Updated evening').check()
      await dialog.getByRole('button', { name: /Prepare migrations/ }).click()
      await expect(dialog.getByText(/Permissions changed/)).toBeVisible()
      await dialog.getByRole('button', { name: /Apply to selected/ }).click()
      await expect(dialog.getByText(/Saved draft/)).toBeVisible()
      await dialog.getByRole('button', { name: 'Keep installed' }).click()
    }
  }
  await open.click()
  await dialog.getByRole('button', { name: 'Check removal' }).click()
  const remove = dialog.getByRole('button', { name: 'Remove unused version' })
  await expect(remove).toBeDisabled()
  await dialog.getByLabel(/rollback or replay/).check()
  await remove.click()
  await expect(dialog).toBeHidden()
  await expect(open).toHaveCount(0)
  expect((await plugins.listPlugins({}, caller)).plugins.filter(p => p.package === 'migrate').map(p => p.version)).toEqual(['2.0.0'])
})
