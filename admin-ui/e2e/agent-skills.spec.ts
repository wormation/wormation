import { Code, createClient } from '@connectrpc/connect'
import { readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { createTestTransport } from './transport'
import { expect, test, type Locator, type Page } from '@playwright/test'
import { presets } from '../src/appearance/presets'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { AssistantService } from '../src/gen/wormation/v1/assistant_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { ColorSchemeMode, SystemService } from '../src/gen/wormation/v1/system_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { record } from '../src/flow/fields/agentLibrary'

test.use({ trace: 'off' })

async function skillScreenshot(element: Locator, file: string) {
  const selection = process.env.GUIDE_SCREENSHOT
  if (process.env.GUIDE_SCREENSHOTS || selection === 'skill-authoring' || selection === file) {
    await element.screenshot({
      animations: 'disabled', path: resolve(import.meta.dirname, '../public/help-screenshots', file),
    })
  }
}

async function checkLayout(page: Page, name: string) {
  for (const [width, colorScheme] of [[1280, 'light'], [1280, 'dark'], [390, 'light'], [390, 'dark']] as const) {
    await page.setViewportSize({ width, height: 844 })
    await page.emulateMedia({ colorScheme })
    await expect(page.locator('html')).toHaveClass(colorScheme === 'dark' ? /dark/ : /^(?!.*dark)/)
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width)
    for (const element of await page.locator('[data-slot="table-container"], [role=dialog]').all()) {
      expect(await element.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true)
    }
    await page.screenshot({ animations: 'disabled', path: test.info().outputPath(`${name}-${width}-${colorScheme}.png`) })
  }
}

test('edit and publish a shared skill, resolve a conflict and restore it', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const login = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const sample = resolve(import.meta.dirname, '../../examples/agent-skills/SKILL.md')
  const preview = await createClient(CredentialService, transport).previewAgentSkillUpload(
    { filename: 'SKILL.md', content: await readFile(sample) },
    { headers: { Authorization: `Bearer ${login.token}` } },
  )
  expect(preview).toMatchObject({ name: 'triage-ticket', omitted: [], ignored: [] })
  await page.goto('/ai/skills')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('link', { name: 'New skill' }).click()
  await expect(page.getByRole('button', { name: 'Ask Flow Assistant' })).toHaveCount(0)
  const trail = page.getByRole('navigation', { name: 'Skills breadcrumbs' })
  const list = trail.getByRole('link', { name: 'Skills' })
  await expect(trail.locator('[aria-current=page]')).toHaveText('New skill')
  await page.getByRole('button', { name: 'Upload skill' }).click()
  await page.getByLabel('Skill file').setInputFiles(sample)
  const upload = page.getByRole('dialog', { name: 'Upload skill' })
  await expect(upload).toContainText(preview.description)
  await expect(upload.locator('pre')).toHaveText(preview.instructions)
  await skillScreenshot(upload, 'skill-upload.png')
  await page.getByRole('button', { name: 'Open in editor' }).click()
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('triage-ticket')
  await expect(trail.locator('[aria-current=page]')).toHaveText('triage-ticket')
  await page.getByRole('button', { name: 'Add required tool' }).click()
  await page.getByLabel('Tool alias 1').fill('lookup')
  await page.getByLabel('Tool purpose 1').fill('Check the order status')
  await page.getByRole('button', { name: 'Save draft', exact: true }).click()
  await expect(page).toHaveURL(/skills\/[0-9a-f-]{36}$/)
  await page.getByRole('button', { name: 'Publish', exact: true }).click()
  await page.getByRole('button', { name: 'Confirm publication' }).click()
  await expect(page.getByLabel('Compare from')).toContainText('v1')
  await skillScreenshot(page.locator('fieldset').filter({ hasText: 'Required tools' }), 'skill-editor.png')
  const second = await page.context().newPage()
  await second.goto(page.url())
  await second.getByLabel('When to use it').fill('My local draft')
  await page.getByLabel('When to use it').fill('Updated ticket instructions')
  await page.getByRole('button', { name: 'Save draft', exact: true }).click()
  await expect(page.getByText('Unsaved changes')).toHaveCount(0)
  await second.getByRole('button', { name: 'Save draft', exact: true }).click()
  const conflict = second.locator('section').filter({ hasText: 'Saved draft (−)' }).last()
  await expect(conflict).toContainText('My local draft')
  await expect(conflict).toContainText('Updated ticket instructions')
  await second.getByRole('button', { name: 'Load saved draft' }).click()
  await expect(second.getByLabel('When to use it')).toHaveValue('Updated ticket instructions')
  await second.close()
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'Preview', exact: true }).click()
  await expect(page.getByText(/Extract the order number/).first()).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
  await list.press('Enter')
  await page.getByRole('searchbox', { name: 'Search skills' }).fill('Updated ticket')
  const link = page.getByRole('link', { name: 'triage-ticket' })
  const row = page.getByRole('row').filter({ has: link })
  await expect(row).toContainText('Unpublished changes')
  await expect(link.locator('svg[aria-hidden=true]')).toBeVisible()
  await checkLayout(page, 'skills')
  await link.press('Enter')
  await expect(trail.locator('[aria-current=page]')).toHaveText('triage-ticket')
  await page.goBack()
  await expect(page.getByRole('searchbox', { name: 'Search skills' })).toHaveValue('Updated ticket')
  await page.goForward()
  await expect(trail.locator('[aria-current=page]')).toHaveText('triage-ticket')
  await page.reload()
  await expect(trail.locator('[aria-current=page]')).toHaveText('triage-ticket')
  await checkLayout(page, 'skill')
  await page.getByRole('button', { name: 'Duplicate' }).click()
  await expect(trail.locator('[aria-current=page]')).toHaveText('New skill')
  await page.getByLabel('Name', { exact: true }).fill('other-ticket')
  await expect(trail.locator('[aria-current=page]')).toHaveText('other-ticket')
  page.once('dialog', d => d.dismiss())
  await list.press('Enter')
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('other-ticket')
  page.once('dialog', d => d.accept())
  await list.press('Enter')
  await expect(link).toBeFocused()
  await expect(page.getByRole('searchbox', { name: 'Search skills' })).toHaveValue('Updated ticket')
  const menu = row.getByRole('button', { name: 'Actions for skill triage-ticket' })
  await menu.press('Enter')
  await page.getByRole('menuitem', { name: 'Archive' }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Archive' }).click()
  await expect(row).toHaveCount(0)
  await page.getByLabel('Archived', { exact: true }).check()
  await link.press('Enter')
  await expect(page.getByText('Archived', { exact: true })).toBeVisible()
  await list.press('Enter')
  await expect(link).toBeFocused()
  await expect(page.getByLabel('Archived', { exact: true })).toBeChecked()
  await menu.press('Enter')
  await page.getByRole('menuitem', { name: 'Restore' }).click()
  await expect(row).toHaveCount(0)
})

test('discover an MCP tool, pin a skill and execute the agent', async ({ page, baseURL }) => {
  test.setTimeout(60_000)
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const login = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${login.token}` } }
  const { credential } = await createClient(CredentialService, transport).createCredential(
    {
      name: 'Skill fixture model',
      type: 'openAiApi',
      fields: {
        apiKey: 'fixture-only', baseUrl: 'http://127.0.0.1:18382/v1', model: 'fixture',
        inputPricePerMillion: '1', outputPricePerMillion: '2',
      },
    },
    caller,
  )
  if (!credential) throw new Error('Expected a model credential')
  const credentials = createClient(CredentialService, transport)
  const { credential: server } = await credentials.createCredential(
    {
      name: 'Fixture order service',
      type: 'mcpServer',
      fields: { baseUrl: 'http://127.0.0.1:18382/mcp' },
    },
    caller,
  )
  if (!server) throw new Error('Expected an MCP credential')
  await createClient(FlowService, transport).saveFlow(
    {
      flow: { name: 'Ticket lookup', nodes: [{ id: 'start', type: 'trigger.subflow' }] },
    },
    caller,
  )
  const { flow } = await createClient(FlowService, transport).saveFlow(
    {
      flow: {
        name: 'Skill binding fixture',
        nodes: [
          { id: 'start', type: 'trigger.start', x: 100, y: 120 },
          {
            id: 'agent',
            name: 'Support agent',
            type: 'ai.agent',
            x: 400,
            y: 120,
            configJson: JSON.stringify({ credential: credential.id, prompt: 'Check order 8' }),
          },
        ],
        edges: [{ from: 'start', to: 'agent' }],
      },
    },
    caller,
  )
  if (!flow) throw new Error('Expected a saved flow')
  const assistant = createClient(AssistantService, transport)
  await assistant.saveAssistantSettings({ settings: { enabled: true, credentialId: credential.id, model: 'fixture' } }, caller)
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('.rm-node').filter({ hasText: 'Support agent' }).locator('.node-tile').dblclick()
  await page.getByRole('button', { name: 'Structured', exact: true }).click()
  await expect(page.getByLabel('Repair an invalid final result')).not.toBeChecked()
  await page.getByRole('button', { name: 'Add output field' }).click()
  const field = page.getByRole('dialog', { name: 'Add output field' })
  await field.getByLabel('Field name').fill('status')
  await field.getByLabel('Required on every item').check()
  await field.getByRole('button', { name: 'Add field', exact: true }).click()
  for (const kind of ['flow', 'http']) {
    await page.getByRole('button', { name: 'Add tool', exact: true }).click()
    await page.getByLabel('Tool type').selectOption(kind)
    await page.getByLabel('Tool name').fill(`ticket_${kind}`)
    if (kind === 'flow') {
      await page.locator('#agent-flow').click()
      await page.getByRole('option', { name: 'Ticket lookup' }).click()
    } else await page.getByLabel('URL', { exact: true }).fill('https://example.invalid/tickets')
    await page.getByRole('button', { name: 'Allow tool', exact: true }).click()
    await page
      .getByRole('article')
      .filter({ hasText: `ticket_${kind}` })
      .getByRole('button', { name: 'Remove' })
      .click()
  }
  await page.getByRole('button', { name: 'Add tool', exact: true }).click()
  await page.getByLabel('Tool type').selectOption('mcp')
  await page.locator('#agent-mcp').click()
  await page.getByRole('option', { name: 'Fixture order service' }).click()
  await page.getByRole('button', { name: 'Find tools' }).click()
  await page.getByRole('checkbox', { name: 'lookup', exact: true }).check()
  await page.getByRole('button', { name: 'Allow selected tools' }).click()
  await page.getByRole('button', { name: 'Add skill', exact: true }).click()
  await page.getByRole('button', { name: 'New skill', exact: true }).click()
  const library = page.getByRole('dialog', { name: 'Skill library' })
  await library.getByLabel('Name', { exact: true }).fill('order-support')
  await library.getByLabel('When to use it').fill('Order status requests')
  await library.getByLabel('Instructions').click()
  await page.keyboard.insertText('Use find_order to check the status.')
  await library.getByRole('button', { name: 'Add required tool' }).click()
  await library.getByLabel('Tool alias 1').fill('find_order')
  await library.getByRole('button', { name: 'Ask Flow Assistant' }).click()
  await library.getByLabel('Ask about this skill').fill('Revise the unsaved order procedure')
  await library.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(library.getByText('Use find_order to check the status and ask for confirmation.', { exact: false })).toBeVisible()
  await skillScreenshot(library.getByRole('region', { name: 'Skill assistant' }), 'skill-assistant.png')
  await library.getByRole('button', { name: 'Discard', exact: true }).click()
  await library.getByRole('button', { name: 'Close Flow Assistant' }).click()
  await assistant.saveAssistantSettings({ settings: { enabled: false } }, caller)
  async function publish() {
    await library.getByRole('button', { name: 'Save draft' }).click()
    await library.getByRole('button', { name: 'Publish', exact: true }).click()
    await library.getByRole('button', { name: 'Confirm publication' }).click()
    await expect(library.getByRole('button', { name: 'Confirm publication' })).toHaveCount(0)
    await library.getByRole('button', { name: 'Close editor' }).click()
  }
  await publish()
  await page.getByRole('button', { name: /order-support v1/ }).click()
  await page.getByLabel('Bind find_order').selectOption({ label: 'lookup' })
  await page.getByRole('button', { name: 'Attach revision' }).click()
  await expect(page.getByText('order-support v1', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByText('Saved', { exact: true }).first()).toBeVisible()
  const runs = createClient(RunService, transport)
  const saved = await createClient(FlowService, transport).getFlow({ id: flow.id }, caller)
  const versions = createClient(VersionService, transport)
  await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: saved.flow?.draftVersion }, caller)
  const { runId } = await runs.startRun({ flowId: flow.id, draft: saved.flow }, caller)
  await expect
    .poll(
      async () => (await runs.listAgentSteps({ runId, nodeId: 'agent', limit: 10 }, caller)).steps.length,
      { timeout: 10000 },
    )
    .toBe(6)
  const output = async (id: string) =>
    runs.getNodeData({ runId: id, nodeId: 'agent', side: DataSide.OUTPUT }, caller)
  await expect
    .poll(async () => (await output(runId)).itemsJson)
    .toContain('"result":{"status":"Ready to collect"}')
  const { steps } = await runs.listAgentSteps({ runId, nodeId: 'agent', limit: 10 }, caller)
  expect(steps[2].stepJson).toContain('"revision":1')
  expect(steps[2].stepJson).not.toContain('Use find_order')
  expect(steps[4].stepJson).toContain('"protocol":"2026-07-28"')
  const agent = saved.flow?.nodes.find((n) => n.id === 'agent')
  if (!agent) throw new Error('Expected the saved agent')
  const original = agent.configJson
  agent.configJson = original.replace('Check order 8', 'Unrelated ticket')
  const unrelated = await runs.startRun({ flowId: flow.id, draft: saved.flow }, caller)
  await expect.poll(async () => (await output(unrelated.runId)).itemsJson).toContain('No lookup needed')
  expect((await runs.listAgentSteps({ runId: unrelated.runId, nodeId: 'agent' }, caller)).steps).toHaveLength(
    2,
  )
  agent.configJson = original.replace('Check the order status', 'Old contract')
  const drift = await runs.startRun({ flowId: flow.id, draft: saved.flow }, caller)
  await expect.poll(async () => (await output(drift.runId)).error).toContain('MCP tool contract changed')
  const count = async () => Number(await (await page.request.get('http://127.0.0.1:18382/mcp/count')).text())
  const initial = await count()
  const preview = page.getByRole('dialog', { name: 'Agent preview' })
  async function ask() {
    await preview.getByLabel('Preview message').fill('Check order 8')
    await preview.getByRole('button', { name: 'Send', exact: true }).click()
    await expect(preview.getByText('Allow lookup on Fixture order service?')).toBeVisible({ timeout: 10000 })
  }
  await page.getByRole('button', { name: 'Preview', exact: true }).click()
  await ask()
  await expect(preview.getByText(/Loaded order-support · v1/)).toBeVisible()
  const policyPage = page.waitForEvent('popup')
  await preview.getByRole('link', { name: 'Server policy' }).click()
  const policyTab = await policyPage
  await expect(policyTab.getByRole('dialog')).toContainText('Protocol 2026-07-28')
  await policyTab.getByRole('dialog').getByRole('link', { name: 'MCP servers' }).press('Enter')
  await expect(policyTab).toHaveURL(/\/ai\/mcp-servers$/)
  await expect(policyTab.getByRole('link', { name: 'Fixture order service' })).toBeFocused()
  await policyTab.close()
  expect(await count()).toBe(initial)
  if (process.env.GUIDE_SCREENSHOTS || process.env.GUIDE_SCREENSHOT === 'agent-preview.png') {
    await preview.screenshot({
      path: resolve(import.meta.dirname, '../public/help-screenshots/agent-preview.png'),
    })
  }
  await preview.getByRole('button', { name: 'Run', exact: true }).click()
  await expect(preview.getByRole('status')).toHaveText('succeeded')
  expect(await count()).toBe(initial + 1)
  const previewReport = await credentials.getAiUsageDetails(
    { query: { credentialId: credential.id, source: 'preview', groupBy: 'flow' } }, caller,
  )
  expect(previewReport.page?.rows).toHaveLength(1)
  expect(previewReport.page?.rows[0]).toMatchObject({ flowId: '', source: 'preview' })
  expect(previewReport.page?.totals?.requests).toBe(3n)
  expect(previewReport.page?.totals?.estimatedMicros).toBe('48')
  const { checkId } = await credentials.discoverMcpTools({ credentialId: server.id }, caller)
  const policy = { credentialId: server.id, checkId, tools: ['lookup'] }
  await credentials.setMcpPolicy({ ...policy, automatic: true }, caller)
  await preview.getByRole('button', { name: 'Run last message again' }).click()
  await expect.poll(count).toBe(initial + 2)
  await expect(preview.getByRole('status')).toHaveText('succeeded')
  await credentials.setMcpPolicy({ ...policy, automatic: false }, caller)
  await page.keyboard.press('Escape')
  await expect(preview).toHaveCount(0)
  await page
    .getByRole('article')
    .filter({ hasText: 'order-support v1' })
    .getByRole('button', { name: 'Edit', exact: true })
    .click()
  await library.getByLabel('When to use it').fill('Order status, including delivery questions')
  await library.getByRole('button', { name: 'Save draft' }).click()
  await expect(library.getByText('Unsaved changes')).toHaveCount(0)
  await library.getByRole('button', { name: 'Close editor' }).click()
  await expect(library).toHaveCount(0)
  await page.getByRole('button', { name: 'Try draft' }).click()
  await ask()
  await expect(preview.getByText(/Loaded order-support · draft/)).toBeVisible()
  await page.setViewportSize({ width: 390, height: 844 })
  await preview.getByRole('button', { name: 'Use sample reply' }).click()
  await preview.getByLabel('Sample reply').fill('"Ready to collect"')
  await preview.getByRole('button', { name: 'Send sample' }).click()
  await expect(preview.getByRole('status')).toHaveText('succeeded')
  expect(await count()).toBe(initial + 2)
  await preview.getByRole('button', { name: 'Steps' }).click()
  await expect(preview.getByText('Validated result')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(preview).toHaveCount(0)
  await page.setViewportSize({ width: 1280, height: 800 })
  await page
    .getByRole('article')
    .filter({ hasText: 'order-support v1' })
    .getByRole('button', { name: 'Edit', exact: true })
    .click()
  await library.getByRole('button', { name: 'Publish', exact: true }).click()
  await library.getByRole('button', { name: 'Confirm publication' }).click()
  await expect(library.getByRole('button', { name: 'Confirm publication' })).toHaveCount(0)
  await library.getByRole('button', { name: 'Close editor' }).click()
  await expect(page.getByText('order-support v1', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Review update' }).click()
  if (process.env.GUIDE_SCREENSHOTS || process.env.GUIDE_SCREENSHOT === 'skill-update.png') {
    await page
      .getByRole('button', { name: 'Update pin' })
      .locator('../..')
      .screenshot({
        path: resolve(import.meta.dirname, '../public/help-screenshots/skill-update.png'),
      })
  }
  await expect(page.getByLabel('Bind find_order')).toHaveValue('lookup')
  await page.getByRole('button', { name: 'Update pin' }).click()
  await expect(page.getByText('order-support v2', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByText('Saved', { exact: true }).first()).toBeVisible()
  const { uses } = await credentials.getAgentSkillUsage({ name: 'order-support' }, caller)
  expect(uses).toEqual(
    expect.arrayContaining([
      expect.objectContaining({ flowId: flow.id, revision: 1, published: true, draft: false }),
      expect.objectContaining({ flowId: flow.id, revision: 2, published: false, draft: true }),
    ]),
  )
  const auth = createClient(AuthService, transport)
  const grant = await auth.issueApiToken(
    {
      name: 'Preview test',
      scopes: ['flows:read', 'flows:write', 'credentials:read', 'runs:execute', 'runs:read'],
    },
    caller,
  )
  async function mcp(name: string, args: Record<string, unknown>) {
    const response = await page.request.post('/mcp', {
      headers: {
        Authorization: `Bearer ${grant.token}`,
        Accept: 'application/json, text/event-stream',
        'MCP-Protocol-Version': '2025-11-25',
      },
      data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } },
    })
    const body: unknown = await response.json()
    if (!record(body) || !record(body.result) || !record(body.result.structuredContent))
      throw new Error(`Failed ${name}: ${JSON.stringify(body)}`)
    return body.result.structuredContent
  }
  try {
    const usage = await credentials.getAiUsageDetails(
      { query: { credentialId: credential.id, groupBy: 'source' } }, caller,
    )
    const viaMcp = await mcp('get_ai_usage_details', { credential_id: credential.id, group_by: 'source' })
    expect(viaMcp).toMatchObject({
      count: usage.page?.count,
      totals: {
        requests: Number(usage.page?.totals?.requests),
        input_tokens: Number(usage.page?.totals?.inputTokens),
        output_tokens: Number(usage.page?.totals?.outputTokens),
        estimated_micros: usage.page?.totals?.estimatedMicros,
        reported_micros: usage.page?.totals?.reportedMicros,
        estimated: Number(usage.page?.totals?.estimated),
      },
      rows: usage.page?.rows.map(row => ({ source: row.source, totals: { requests: Number(row.totals?.requests) } })),
    })
    expect(JSON.stringify(viaMcp)).not.toMatch(/fixture-only|127\.0\.0\.1|Check order 8/)
    const config: unknown = JSON.parse(original)
    if (!record(config)) throw new Error('Missing config')
    const published = await mcp('agent_library', { operation: 'history', name: 'order-support' })
    if (!Array.isArray(published.skills) || !record(published.skills[1])) throw new Error('Missing revision')
    const id = published.skills[1].id
    config.skills = [{ id, bindings: { find_order: 'lookup' } }]
    const started = await mcp('run_flow', {
      flow_id: flow.id,
      target_node: 'agent',
      preserves_behavior_versions: true,
      draft: { nodes: [{ id: 'agent', type: 'ai.agent', config }] },
      agent_preview: { preview_id: crypto.randomUUID(), draft_skills: [id], message: 'Check order 8' },
    })
    const get = () => mcp('get_agent_preview', { run_id: started.run_id })
    await expect.poll(async () => (await get()).status).toBe('waiting')
    const { pending } = await get()
    if (!record(pending) || typeof started.run_id !== 'string') throw new Error('Missing preview decision')
    await expect(runs.getAgentPreview({ runId: started.run_id }, caller)).rejects.toThrow(/preview/)
    await mcp('decide_agent_tool', {
      run_id: started.run_id,
      step: pending.step,
      call_id: pending.call_id,
      pause_id: pending.pause_id,
      action: 'sample',
      sample: 'Ready to collect',
    })
    await expect.poll(async () => (await get()).status).toBe('succeeded')
    expect(await count()).toBe(initial + 2)
  } finally {
    await auth.revokeApiToken({ id: grant.metadata?.id }, caller)
  }
  await page.getByRole('button', { name: 'Remove skill' }).click()
  await expect(page.getByText('order-support v2', { exact: true })).toHaveCount(0)
  const { bundleJson } = await createClient(VersionService, transport).exportAgentDraft(
    { draft: saved.flow },
    caller,
  )
  expect(bundleJson).toContain('"format": 5')
  expect(bundleJson).toContain('order-support@1')
  expect(bundleJson).not.toContain(server.id)
  await page.goto('/admin/settings/environments')
  const review = page.getByRole('dialog', { name: 'Review bundled skills' })
  const conflict = bundleJson.replace('Use find_order to check the status.', 'Changed instructions')
  await page.locator('input[type="file"]').setInputFiles({
    name: 'conflict.json', mimeType: 'application/json', buffer: Buffer.from(conflict),
  })
  await page.getByRole('button', { name: 'Import bundle' }).click()
  await expect(review).toContainText('Changed instructions')
  await expect(review.getByRole('button', { name: 'Confirm import' })).toBeDisabled()
  await review.getByLabel('Destination').selectOption('create')
  await review.getByLabel('New skill name').fill('cancelled-order-import')
  await review.getByRole('button', { name: 'Cancel' }).click()
  await expect(review).toHaveCount(0)
  expect((await credentials.getAgentSkillHistory({ name: 'cancelled-order-import' }, caller)).skills).toEqual([])
  await page
    .locator('input[type="file"]')
    .setInputFiles({ name: 'agent.json', mimeType: 'application/json', buffer: Buffer.from(bundleJson) })
  await page.getByRole('button', { name: 'Import bundle' }).click()
  await expect(review).toContainText('Reuse identical revision v1')
  await review.getByRole('button', { name: 'Confirm import' }).click()
  await page.getByRole('link', { name: 'Open imported draft' }).click()
  await expect(page).toHaveURL(/\/flows\/[^/]+$/)
  await expect(page.locator('.rm-node')).toHaveCount(2)
})

test('a viewer can inspect an agent but cannot change tools or start previews', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const password = 'browser-smoke-password'
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const team = createClient(TeamService, transport)
  const email = 'agent-viewer@example.test'
  const invite = await team.invite({ email, role: 'viewer' }, caller)
  await team.redeemInvitation({ token: invite.token, displayName: 'Agent viewer', password })
  const viewer = await createClient(AuthService, transport).login({ email, password })
  const budgets = createClient(CredentialService, transport)
  const before = await budgets.getAiUsage({}, caller)
  await expect(budgets.setAiBudget(
    { change: { case: 'usdLimitMicros', value: 0n } },
    { headers: { Authorization: `Bearer ${viewer.token}` } },
  )).rejects.toMatchObject({ code: Code.PermissionDenied })
  const after = await budgets.getAiUsage({}, caller)
  expect([after.budget, after.usdLimitMicros]).toEqual([before.budget, before.usdLimitMicros])
  const { credential } = await createClient(CredentialService, transport).createCredential({
    name: 'Viewer fixture model', type: 'openAiApi',
    fields: { apiKey: 'fixture-only', baseUrl: 'http://127.0.0.1:18382/v1', model: 'fixture' },
  }, caller)
  if (!credential) throw new Error('Expected a model credential')
  const { flow } = await createClient(FlowService, transport).saveFlow({
    flow: {
      name: 'Read-only agent',
      nodes: [
        { id: 'start', type: 'trigger.start', x: 100, y: 120 },
        { id: 'agent', name: 'View agent', type: 'ai.agent', x: 400, y: 120,
          configJson: JSON.stringify({ credential: credential.id, prompt: 'Hello' }) },
      ],
      edges: [{ from: 'start', to: 'agent' }],
    },
  }, caller)
  if (!flow) throw new Error('Expected a saved flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('.rm-node').filter({ hasText: 'View agent' }).locator('.node-tile').dblclick()
  await expect(page.getByRole('button', { name: 'Expand node details' })).toBeVisible()
  await expect(page.getByRole('button', { name: /^(Preview|Add tool|Add skill|Try draft)$/ })).toHaveCount(0)
  for (const route of ['', 'skills', 'mcp-servers', 'used-models', 'usage']) {
    await page.goto(`/ai/${route}`)
    await expect(page).toHaveURL(/\/flows$/)
  }
})

function captureReport(filename: string) {
  return (
    process.env.GUIDE_SCREENSHOTS ||
    process.env.GUIDE_SCREENSHOT === 'ai-reports' ||
    process.env.GUIDE_SCREENSHOT === filename
  )
}

test('trace an AI model to an inherited draft node and back', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const login = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${login.token}` } }
  const api = createClient(CredentialService, transport)
  const { credential } = await api.createCredential(
    { name: 'Support reports', type: 'openAiApi', fields: { apiKey: 'fixture-only', model: 'gpt-4' } },
    caller,
  )
  if (!credential) throw new Error('Expected a model credential')
  const { flow } = await createClient(FlowService, transport).saveFlow(
    {
      flow: {
        name: 'Model review',
        nodes: [
          { id: 'start', type: 'trigger.start' },
          {
            id: 'reply',
            name: 'Reply to ticket',
            type: 'ai.chat',
            configJson: JSON.stringify({ credential: credential.id, prompt: 'Reply' }),
          },
        ],
        edges: [{ from: 'start', to: 'reply' }],
      },
    },
    caller,
  )
  await page.goto('/ai/')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'AI overview' })).toBeVisible()
  const nav = page.getByRole('navigation', { name: 'AI', exact: true })
  await expect(nav.locator('a svg')).toHaveCount(5)
  await expect(nav.locator('[aria-current=page]')).toHaveText('Overview')
  if (captureReport('ai-overview.png')) {
    await expect(page.getByRole('heading', { name: 'Configured now' })).toBeVisible()
    await nav
      .locator('..')
      .screenshot({ path: resolve(import.meta.dirname, '../public/help-screenshots/ai-overview.png') })
  }
  await nav.getByRole('link', { name: 'Used Models' }).click()
  await expect(page.getByLabel('Lifecycle')).toHaveCount(0)
  await page.getByLabel('Search', { exact: true }).fill('gpt-4')
  await page.getByRole('button', { name: 'Apply filters' }).click()
  await page
    .getByRole('button', { name: /gpt-4 OpenAI/ })
    .first()
    .press('Enter')
  await page.getByRole('button', { name: /Support reports/ }).click()
  await expect(page.getByText(/Draft only.*Credential default/)).toBeVisible()
  const open = page.getByRole('link', { name: 'Open node' }).first()
  await expect(open).toHaveAttribute('href', `/flows/${flow?.id}?focusNode=reply`)
  if (captureReport('used-models.png')) {
    await nav
      .locator('..')
      .screenshot({ path: resolve(import.meta.dirname, '../public/help-screenshots/used-models.png') })
  }
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect(nav.locator('[aria-current=page]')).toHaveText('Used Models')
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
  await page.setViewportSize({ width: 1280, height: 900 })
  await open.click()
  await expect(page).toHaveURL(/\/flows\//)
  await page.goBack()
  await expect(open).toBeVisible()
  await page.getByRole('link', { name: 'View usage' }).first().click()
  await expect(page.getByLabel('Exact model ID')).toHaveValue('gpt-4')
  await expect(page.getByLabel('Monthly tokens')).toBeVisible()
})

test('review monthly AI usage and set and remove a budget', async ({ page }) => {
  await page.goto('/ai/usage')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByLabel('Monthly tokens').fill('1000000')
  await page.getByRole('button', { name: 'Save budget' }).click()
  await expect(page.getByRole('progressbar', { name: 'Token budget used' })).toHaveAttribute('max', '1000000')
  await page.getByLabel('Monthly USD').fill('0.0000001')
  await expect(page.getByRole('button', { name: 'Save limit' })).toBeDisabled()
  await page.getByLabel('Monthly USD').fill('25.125')
  await page.getByRole('button', { name: 'Save limit' }).click()
  const limit = page.getByRole('progressbar', { name: 'Spending limit used' })
  await expect(limit).toHaveAttribute('max', '25125000')
  await expect(page.getByLabel('Monthly tokens')).toHaveValue('1000000')
  if (captureReport('ai-usage.png')) {
    await expect(page.getByRole('heading',{name:'Usage details'})).toBeVisible()
    await expect(page.getByText('Loading AI report…')).toHaveCount(0)
    await page
      .locator('section')
      .filter({ has: page.getByRole('heading', { name: 'AI usage' }) })
      .last()
      .screenshot({ path: resolve(import.meta.dirname, '../public/help-screenshots/ai-usage.png') })
  }
  await page.getByRole('button', { name: 'Remove budget' }).click()
  await expect(page.getByText(/No budget set/)).toBeVisible()
  await expect(limit).toBeVisible()
  await page.getByRole('button', { name: 'Remove limit' }).click()
  await expect(limit).toHaveCount(0)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect(page.getByLabel('Monthly tokens')).toBeVisible()
  await page.addStyleTag({
    content: `[data-scheme="custom-preview"]{--primary:#7450bd;--background:#fcfaff;--foreground:#231940}`,
  })
  await page
    .locator('section')
    .filter({ has: page.getByRole('heading', { name: 'AI usage' }) })
    .last()
    .evaluate((element) => element.setAttribute('data-scheme', 'custom-preview'))
  await page.getByLabel('Monthly tokens').fill('0')
  await expect(page.getByText(/Zero blocks/)).toBeVisible()
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Save budget' })).toBeFocused()
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
})

test('add and check a public MCP server without a bearer token', async ({ page }) => {
  await page.goto('/ai/mcp-servers')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'Add server' }).click()
  const form = page.getByRole('dialog', { name: 'New credential' })
  await form.getByLabel('Name', { exact: true }).fill('Public catalog')
  await form.locator('#credential-baseUrl').fill('http://127.0.0.1:18382/mcp/public')
  const auth = form.getByRole('combobox', { name: 'Authentication' })
  await expect(auth).toContainText('No authentication')
  await expect(form.locator('#credential-token')).toHaveCount(0)
  await auth.click()
  await page.getByRole('option', { name: 'Bearer token' }).click()
  await form.getByRole('button', { name: 'Test connection' }).click()
  await expect(form).toContainText('Provide a bearer token')
  await form.locator('#credential-token').fill('discarded-test-value')
  await auth.click()
  await page.getByRole('option', { name: 'No authentication' }).click()
  await expect(form.locator('#credential-token')).toHaveCount(0)
  await form.getByRole('button', { name: 'Test connection' }).click()
  await expect(form.getByText('Connection test passed')).toBeVisible({ timeout: 15000 })
  await form.getByRole('button', { name: 'Save credential' }).click()
  await expect(form).toHaveCount(0)
  await page.getByRole('link', { name: 'Public catalog' }).click()
  const check = page.getByRole('dialog', { name: 'Public catalog' })
  await expect(check).toContainText('Protocol 2024-11-05', { timeout: 15000 })
  await expect(check).toContainText('lookup')
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Actions for server Public catalog' }).click()
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
  await expect(page.locator('#credential-mcp-auth')).toContainText('No authentication')
  await page.getByRole('button', { name: 'Cancel' }).click()

  await page.getByRole('button', { name: 'Add server' }).click()
  await form.getByLabel('Name', { exact: true }).fill('Protected catalog')
  await form.locator('#credential-baseUrl').fill('http://127.0.0.1:18382/mcp/protected')
  await auth.click()
  await page.getByRole('option', { name: 'Bearer token' }).click()
  await form.locator('#credential-token').fill('fixture-valid-token')
  await form.getByRole('button', { name: 'Save credential' }).click()
  await page.getByRole('button', { name: 'Actions for server Protected catalog' }).click()
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
  await expect(page.locator('#credential-mcp-auth')).toContainText('Bearer token')
  await expect(page.locator('#credential-mcp-auth')).toBeDisabled()
  await expect(page.locator('#credential-token')).toHaveValue('')
  await page.getByRole('button', { name: 'Test connection' }).click()
  await expect(page.getByText('Connection test passed')).toBeVisible()
})

test('check an MCP server, review its policy and send one confirmed call', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const login = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${login.token}` } }
  const { credential } = await createClient(CredentialService, transport).createCredential(
    {
      name: 'Order tools',
      type: 'mcpServer',
      fields: { baseUrl: 'http://127.0.0.1:18382/mcp' },
    },
    caller,
  )
  if (!credential) throw new Error('Expected an MCP credential')
  let discoveries = 0
  page.on('request', request => {
    if (request.url().endsWith('/DiscoverMcpTools')) discoveries++
  })
  const count = async () => Number(await (await page.request.get('http://127.0.0.1:18382/mcp/count')).text())
  const initial = await count()
  await page.goto('/ai/mcp-servers')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const search = page.getByRole('searchbox', { name: 'Search MCP servers' })
  await search.fill('Order tools')
  const link = page.getByRole('link', { name: 'Order tools' })
  await expect(link.locator('svg[aria-hidden=true]')).toBeVisible()
  await checkLayout(page, 'servers')
  expect(discoveries).toBe(0)
  await link.press('Enter')
  const dialog = page.getByRole('dialog', { name: 'Order tools' })
  await expect(dialog).toContainText('Protocol 2026-07-28')
  await expect(page).toHaveURL(`/ai/mcp-servers?server=${credential.id}`)
  const trail = dialog.getByRole('navigation', { name: 'MCP servers breadcrumbs' })
  await expect(trail.locator('[aria-current=page]')).toHaveText('Order tools')
  expect(discoveries).toBe(1)
  await page.goBack()
  await expect(link).toBeFocused()
  await page.goForward()
  await expect(dialog).toContainText('Protocol 2026-07-28')
  await page.reload()
  await expect(dialog).toContainText('Protocol 2026-07-28')
  expect(discoveries).toBe(3)
  await checkLayout(page, 'server')
  await trail.getByRole('link').press('Enter')
  await expect(page).toHaveURL('/ai/mcp-servers')
  await expect(link).toBeFocused()
  await expect(search).toHaveValue('Order tools')
  await page.getByRole('row').filter({ has: link }).getByRole('button', { name: 'Check connection' }).click()
  await expect(dialog).toContainText('Protocol 2026-07-28')
  expect(discoveries).toBe(4)
  expect(await count()).toBe(initial)
  await page.setViewportSize({ width: 1280, height: 844 })
  await page.emulateMedia({ colorScheme: 'light' })
  await dialog.getByText('lookup · Ask first').click()
  await dialog.getByLabel('Preview policy').selectOption('automatic')
  await expect(dialog).toContainText('lookup · Automatic')
  await dialog.getByRole('button', { name: 'Check again' }).click()
  await expect(dialog).toContainText('lookup · Automatic')
  await dialog.getByRole('button', { name: 'Check bindings' }).click()
  await expect(dialog).toContainText('All saved pins match.')
  await dialog.getByText('lookup · Automatic').click()
  await dialog.getByLabel('Arguments for lookup').fill('{"order":8}')
  if (process.env.GUIDE_SCREENSHOTS || process.env.GUIDE_SCREENSHOT === 'mcp-check.png') {
    await dialog.screenshot({
      path: resolve(import.meta.dirname, '../public/help-screenshots/mcp-check.png'),
    })
  }
  await dialog.getByRole('button', { name: 'Try tool' }).click()
  await page.getByRole('button', { name: 'Run tool' }).click()
  await expect(dialog).toContainText('Ready to collect')
  expect(await count()).toBe(initial + 1)
  await dialog.getByRole('button', { name: 'Ask first for all' }).click()
  await expect(dialog).toContainText('lookup · Ask first')
  await dialog.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page).toHaveURL('/ai/mcp-servers')
  const system = createClient(SystemService, transport)
  const { scheme } = await system.createCustomColorScheme({
    name: 'Directory focus', mode: ColorSchemeMode.DARK,
    tokens: { ...presets['default-dark'], ring: '#ffac61' },
  }, caller)
  if (!scheme) throw new Error('Missing custom color scheme')
  try {
    await page.evaluate(id => localStorage.setItem('rustmation.appearance', JSON.stringify({
      mode: 'dark', darkScheme: `custom-${id}`,
    })), scheme.id)
    await page.reload()
    await expect(link).toHaveCSS('--scheme-ring', '#ffac61')
    await link.press('Enter')
    await expect(trail.getByRole('link')).toBeFocused()
    await expect(trail.getByRole('link')).toHaveCSS('outline-color', 'rgb(255, 172, 97)')
  } finally {
    await system.deleteCustomColorScheme({ id: scheme.id }, caller)
  }
})

test('empty, unauthorized and unreachable MCP servers disclose no credentials', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const login = await createClient(AuthService, transport).login(account)
  for (const [name, url] of [
    ['Empty catalogue', 'http://127.0.0.1:18382/mcp/empty'],
    ['Unauthorized catalogue', 'http://127.0.0.1:18382/mcp/unauthorized'],
    ['Unavailable catalogue', 'http://127.0.0.1:1/mcp'],
  ]) {
    await createClient(CredentialService, transport).createCredential(
      {
        name,
        type: 'mcpServer',
        fields: { baseUrl: url, token: 'fixture-secret-token' },
      },
      { headers: { Authorization: `Bearer ${login.token}` } },
    )
  }
  await page.goto('/ai/mcp-servers')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  for (const name of ['Empty catalogue', 'Unauthorized catalogue', 'Unavailable catalogue']) {
    await page
      .getByRole('row')
      .filter({ hasText: name })
      .getByRole('button', { name: 'Check connection' })
      .click()
    const dialog = page.getByRole('dialog', { name })
    await expect(dialog).toContainText(
      name === 'Empty catalogue' ? 'The server lists no tools.' : 'bearer token',
    )
    await expect(dialog).not.toContainText(/private-response|fixture-secret-token/)
    await expect(dialog.getByRole('button', { name: 'Try tool' })).toHaveCount(0)
    await page.keyboard.press('Escape')
    await expect(dialog).toHaveCount(0)
    await expect(page).toHaveURL('/ai/mcp-servers')
  }
})
