import { createClient } from '@connectrpc/connect'
import { resolve } from 'node:path'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'

test('edit and publish a shared skill, resolve a conflict and restore it', async ({ page }) => {
  await page.goto('/ai/skills')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('link', { name: 'New skill' }).click()
  await page.getByLabel('Import SKILL.md').setInputFiles(resolve(import.meta.dirname, '../../examples/agent-skills/SKILL.md'))
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('triage-ticket')
  await page.getByRole('button', { name: 'Add required tool' }).click()
  await page.getByLabel('Tool alias 1').fill('lookup')
  await page.getByLabel('Tool purpose 1').fill('Check the order status')
  await page.getByRole('button', { name: 'Save draft', exact: true }).click()
  await expect(page).toHaveURL(/skills\/[0-9a-f-]{36}$/)
  await page.getByRole('button', { name: 'Publish', exact: true }).click()
  await page.getByRole('button', { name: 'Confirm publication' }).click()
  await expect(page.getByLabel('Compare from')).toContainText('v1')
  if (process.env.GUIDE_SCREENSHOTS || process.env.GUIDE_SCREENSHOT === 'skill-editor.png') {
    await page.locator('fieldset').filter({ hasText: 'Required tools' }).screenshot({
      path: resolve(import.meta.dirname, '../public/help-screenshots/skill-editor.png'),
    })
  }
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
  await page.getByRole('link', { name: 'All skills' }).click()
  await page.getByRole('searchbox', { name: 'Search skills' }).fill('Updated ticket')
  const row = page.getByRole('listitem').filter({ has: page.getByRole('link', { name: /triage-ticket/ }) })
  await expect(row).toContainText('Unpublished changes')
  await row.getByRole('button', { name: 'Archive' }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Archive' }).click()
  await expect(row).toHaveCount(0)
  await page.getByLabel('Archived', { exact: true }).check()
  await row.getByRole('button', { name: 'Restore' }).click()
  await expect(row).toHaveCount(0)
})

test('discover an MCP tool, pin a skill and execute the agent', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const login = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${login.token}` } }
  const { credential } = await createClient(CredentialService, transport).createCredential({
    name: 'Skill fixture model', type: 'openAiApi', fields: { apiKey: 'fixture-only', baseUrl: 'http://127.0.0.1:18382/v1', model: 'fixture' },
  }, caller)
  if (!credential) throw new Error('Expected a model credential')
  await createClient(CredentialService, transport).createCredential({
    name: 'Fixture order service', type: 'mcpServer', fields: { baseUrl: 'http://127.0.0.1:18382/mcp' },
  }, caller)
  const { flow } = await createClient(FlowService, transport).saveFlow({
    flow: {
      name: 'Skill binding fixture',
      nodes: [
        { id: 'start', type: 'trigger.start', x: 100, y: 120 },
        { id: 'agent', name: 'Support agent', type: 'ai.agent', x: 400, y: 120,
          configJson: JSON.stringify({ credential: credential.id, prompt: 'Check order 8', outputSchema: { type: 'object', required: ['status'], properties: { status: { type: 'string' } } } }) },
      ],
      edges: [{ from: 'start', to: 'agent' }],
    },
  }, caller)
  if (!flow) throw new Error('Expected a saved flow')
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('.rm-node').filter({ hasText: 'Support agent' }).locator('.node-tile').dblclick()
  await page.getByText('Browse MCP tools', { exact: true }).click()
  await page.locator('#agent-mcp').click()
  await page.getByRole('option', { name: 'Fixture order service' }).click()
  await page.getByRole('button', { name: 'Find tools' }).click()
  await page.getByRole('button', { name: 'lookup', exact: true }).click()
  await page.getByRole('button', { name: 'Allow tool' }).click()
  const libraryResponse = page.waitForResponse(response => response.url().endsWith('/AgentLibrary'))
  await page.getByText('Skill library', { exact: true }).click()
  await libraryResponse
  const library = page.locator('details').filter({ has: page.getByText('Skill library', { exact: true }) }).last()
  await library.getByLabel('Name', { exact: true }).fill('order-support')
  await library.getByLabel('When to use it').fill('Order status requests')
  await library.getByLabel('Instructions').fill('Use find_order to check the status.')
  await library.getByLabel('Required aliases').fill('find_order')
  await library.getByRole('button', { name: 'Save draft' }).click()
  await library.getByRole('button', { name: 'Publish saved draft' }).click()
  await library.getByRole('combobox').selectOption({ label: 'lookup' })
  await library.getByRole('button', { name: 'Attach revision' }).click()
  const bindings = page.getByLabel('Skill bindings (JSON)', { exact: true })
  await expect(bindings).toHaveValue(/"find_order": "lookup"/)
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByText('Saved', { exact: true }).first()).toBeVisible()
  const runs = createClient(RunService, transport)
  const saved = await createClient(FlowService, transport).getFlow({ id: flow.id }, caller)
  const { runId } = await runs.startRun({ flowId: flow.id, draft: saved.flow }, caller)
  await expect.poll(async () => (await runs.listAgentSteps({ runId, nodeId: 'agent', limit: 10 }, caller)).steps.length, { timeout: 10000 }).toBe(6)
  const output = async (id: string) => runs.getNodeData({ runId: id, nodeId: 'agent', side: DataSide.OUTPUT }, caller)
  await expect.poll(async () => (await output(runId)).itemsJson).toContain('"result":{"status":"Ready to collect"}')
  const { steps } = await runs.listAgentSteps({ runId, nodeId: 'agent', limit: 10 }, caller)
  expect(steps[2].stepJson).toContain('"revision":1')
  expect(steps[2].stepJson).not.toContain('Use find_order')
  expect(steps[4].stepJson).toContain('"protocol":"2026-07-28"')
  const agent = saved.flow?.nodes.find(n => n.id === 'agent')
  if (!agent) throw new Error('Expected the saved agent')
  const original = agent.configJson
  agent.configJson = original.replace('Check order 8', 'Unrelated ticket')
  const unrelated = await runs.startRun({ flowId: flow.id, draft: saved.flow }, caller)
  await expect.poll(async () => (await output(unrelated.runId)).itemsJson).toContain('No lookup needed')
  expect((await runs.listAgentSteps({ runId: unrelated.runId, nodeId: 'agent' }, caller)).steps).toHaveLength(2)
  agent.configJson = original.replace('Check the order status', 'Old contract')
  const drift = await runs.startRun({ flowId: flow.id, draft: saved.flow }, caller)
  await expect.poll(async () => (await output(drift.runId)).error).toContain('MCP tool contract changed')
  await library.getByRole('button', { name: 'Detach' }).click()
  await expect(bindings).toHaveValue('[]')
})
