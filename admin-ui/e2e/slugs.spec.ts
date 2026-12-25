import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { DataPolicy, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

test('German slugs agree in preview, draft and production after an explicit upgrade', async ({ baseURL, page, request }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'Requires behavior versions')
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const runs = createClient(RunService, transport)
  const expression = '{{ slug($json.title, $json.language) }}'
  const slugConfig = { operation: 'slug', inputField: 'title' }
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Slug languages', settings: { dataPolicy: DataPolicy.FULL },
    nodes: [
      { id: 'web', type: 'trigger.webhook', behaviorVersion: 2, configJson: '{"path":"slug-test","responseMode":"whenFinished","useRawData":true}' },
      { id: 'fields', type: 'core.set', x: 250, configJson: JSON.stringify({ assignments: [{ name: 'inline', value: expression }] }) },
      { id: 'legacy', type: 'core.transformText', x: 500, configJson: JSON.stringify({ ...slugConfig, outputField: 'legacy' }) },
      { id: 'title', type: 'core.transformText', x: 750, behaviorVersion: 1, configJson: JSON.stringify({ ...slugConfig, language: 'de' }) },
    ],
    edges: [{ from: 'web', to: 'fields' }, { from: 'fields', to: 'legacy' }, { from: 'legacy', to: 'title' }],
  } }, caller)
  if (!flow) throw new Error('Missing slug flow')
  const flowId = flow.id
  const publication = await versions.publishFlow({ flowId, expectedDraftVersion: flow.draftVersion }, caller)
  await versions.setFlowActive({ flowId, enabled: true, expectedPublishedVersion: publication.flow?.publishedVersion }, caller)
  const data = ['de', 'DE-at', 'de-CH'].map(language => ({ title: 'MüllerStraße', language }))
  const live = '/webhook/default/slug-test'
  async function check(path: string, result: string) {
    const response = await request.post(`http://127.0.0.1:18380${path}`, { data })
    expect(response.status()).toBe(200)
    const { runs: [run] } = await runs.listRuns({ flowId }, caller)
    const output = await runs.getNodeData({ runId: run.id, nodeId: 'title', side: DataSide.OUTPUT }, caller)
    expect(JSON.parse(output.itemsJson)).toEqual(data.map(item => ({
      ...item, inline: 'mueller-strasse', legacy: 'müller-straße', result,
    })))
    return run.id
  }
  const runId = await check(live, 'müller-straße')
  for (const offset of data.keys()) {
    const preview = await flows.previewExpression({
      runId, nodeId: 'fields', expression, sample: { sourceNodeId: 'web', sourcePort: 'main', offset },
    }, caller)
    expect(preview.resultJson).toBe('"mueller-strasse"')
  }

  await page.goto(`/flows/${flowId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('.vue-flow__node[data-id="title"]').dblclick()
  const language = page.getByRole('combobox', { name: 'Language' })
  await page.getByRole('button', { name: 'Preview upgrade to v2' }).click()
  await page.getByRole('button', { name: 'Upgrade draft' }).click()
  await expect(language).toHaveText('Default (keep Unicode)')
  await language.click()
  await page.getByRole('option', { name: 'German', exact: true }).click()
  await language.click()
  await page.getByRole('option', { name: 'Default (keep Unicode)' }).click()
  await expect(language).toHaveText('Default (keep Unicode)')
  await language.click()
  await page.getByRole('option', { name: 'German', exact: true }).click()
  await page.keyboard.press('Escape')
  const saved = async () => (await flows.getFlow({ id: flowId }, caller)).flow
  await expect(async () => {
    const save = page.getByRole('button', { name: /^Save draft/ })
    if (await save.isEnabled()) await save.click()
    const title = (await saved())?.nodes.find(n => n.id === 'title')
    expect(title?.behaviorVersion).toBe(2)
    expect(JSON.parse(title?.configJson ?? '{}')).toEqual({ ...slugConfig, language: 'de' })
  }).toPass({ timeout: 5000 })
  const draft = await saved()
  if (!draft) throw new Error('Missing upgraded draft')
  const listener = await flows.listenForWebhook({ flowId, nodeId: 'web', draft }, caller)
  await check(listener.path, 'mueller-strasse')
  await check(live, 'müller-straße')
  await versions.publishFlow({
    flowId, expectedDraftVersion: draft.draftVersion, expectedPublishedVersion: publication.flow?.publishedVersion,
  }, caller)
  await check(live, 'mueller-strasse')

  await page.locator('.vue-flow__node[data-id="fields"]').dblclick()
  await page.getByRole('button', { name: 'Expand expression and preview' }).last().click()
  const dialog = page.getByRole('dialog', { name: 'Edit expression' })
  await dialog.locator('.cm-content').fill('')
  await dialog.getByRole('button', { name: 'Help', exact: true }).click()
  const search = dialog.getByRole('searchbox', { name: 'Search expression help' })
  await search.fill('slug')
  await search.press('Enter')
  await expect(dialog.locator('.cm-content')).toContainText('slug("Grüße aus Köln", "de")')
  await expect(dialog.locator('pre')).toHaveText('"gruesse-aus-koeln"')
})
