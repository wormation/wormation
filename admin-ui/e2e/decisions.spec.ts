import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'
import { resolve } from 'node:path'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { ApprovalDecision, DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { record } from '../src/flow/fields/agentLibrary'
import { createTestTransport } from './transport'

test.use({ trace: 'off' })
const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
async function setup(baseURL: string | undefined, name: string) {
  if (!baseURL) throw new Error('Expected local stack')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const { credential } = await createClient(CredentialService, transport).createCredential(
    {
      name,
      type: 'openAiApi',
      fields: { apiKey: 'fixture-only', baseUrl: 'http://127.0.0.1:18382/v1' },
    },
    caller,
  )
  if (!credential) throw new Error('Expected a credential')
  return { caller, transport, auth, credential, flows: createClient(FlowService, transport) }
}
async function login(page: Page, url: string, email = account.email) {
  await page.goto(url)
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
}
function node(page: Page, name: string) {
  return page.locator('.rm-node').filter({ has: page.getByText(name, { exact: true }) })
}
async function add(page: Page, source: string, name: string) {
  await node(page, source.split(' (')[0]).locator('.node-tile').hover()
  await page.getByRole('button', { name: `Add a node after ${source}`, exact: true }).click()
  const search = page.getByRole('combobox', { name: 'Search nodes' })
  await search.fill(name)
  await search.press('Enter')
  await page.getByRole('button', { name: 'Fit View', exact: true }).click()
}
for (const name of ['AI Yes/No', 'AI Decide']) {
  test(`${name} edits and runs connected outputs`, async ({ page, baseURL, browser }) => {
    test.setTimeout(60_000)
    const single = name === 'AI Yes/No'
    const { caller, credential, flows, transport } = await setup(baseURL, `${name} fixture`)
    await page.emulateMedia({ colorScheme: single ? 'light' : 'dark' })
    await login(page, '/flows')
    await page.getByRole('button', { name: 'New flow', exact: true }).click()
    await page.getByRole('textbox', { name: 'Flow name' }).fill(`${name} routing`)
    await add(page, 'Start', name)
    await page.locator('[id$="-credential"][role="combobox"]').click()
    await page.getByRole('option', { name: credential.name }).click()
    await page.getByRole('button', { name: 'Find models' }).click()
    await expect(page.getByText(/unfiltered list/)).toBeVisible()
    await page.getByLabel('Decision model', { exact: true }).fill('fixture-decision')
    const route = page.getByRole('combobox', { name: /Route by/ })
    const uncertain = page.getByRole('checkbox', { name: /uncertain/ })
    if (single) {
      await page.getByLabel('Question', { exact: true }).fill('Is this spam?')
    } else {
      await page.getByRole('button', { name: 'Expand node details' }).press('Enter')
      await page.getByLabel('Instructions', { exact: true }).fill('Is this spam?')
      await page.getByRole('button', { name: 'Add question' }).click()
      await page.getByLabel('Question 2 name').fill('team')
      await page.getByRole('button', { name: 'Choice', exact: true }).click()
      await page.getByLabel('Instructions', { exact: true }).fill('Which team?')
      await page.getByLabel('Option 1').fill('shipping')
      await page.getByLabel('Option 2').fill('billing')
      await page.getByRole('button', { name: 'Add question' }).click()
      await page.getByLabel('Question 3 name').fill('severity')
      await page.getByRole('button', { name: 'Score', exact: true }).click()
      await page.getByLabel('Instructions', { exact: true }).fill('Rate severity')
      await page.getByLabel('Level 1').fill('low')
      await page.getByLabel('Level 2').fill('high')
      await route.selectOption('team')
      await expect(route.locator('option[value="severity"]')).toBeDisabled()
      await page.getByRole('button', { name: 'Restore sidebar' }).click()
    }
    await uncertain.check()
    const labels = single ? ['true', 'false', 'uncertain'] : ['shipping', 'billing', 'uncertain']
    for (const port of labels) await add(page, `${name} (${port})`, 'No Operation')
    await expect(node(page, 'No Operation')).toHaveCount(3)
    await node(page, name).locator('.node-tile').dblclick()
    if (single) {
      await uncertain.uncheck()
      await expect(node(page, name).getByText('uncertain')).toHaveCount(0)
      await page.getByRole('button', { name: 'Undo', exact: true }).click()
      await expect(uncertain).toBeChecked()
    } else {
      const question = page.getByRole('button', { name: /team.*Choice.*Routes the item/ })
      if (!(await page.getByLabel('Question 2 name').isVisible())) await question.click()
      await page.getByRole('button', { name: 'Move entry 2 up' }).press('Enter')
      await expect(page.getByLabel('Option 1')).toHaveValue('billing')
      await page.getByLabel('Question 2 name').fill('owner')
      await expect(route).toHaveValue('owner')
      await page.getByRole('button', { name: 'Undo', exact: true }).click()
      await expect(route).toHaveValue('team')
    }
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByText('Saved', { exact: true }).first()).toBeVisible()
    await expect(node(page, name).getByRole('img', { name: /^Configuration warning:/ })).toHaveCount(0)
    const { flow } = await flows.getFlow({ id: new URL(page.url()).pathname.split('/').at(-1) }, caller)
    expect(flow?.edges).toHaveLength(4)
    const byPort = (port: string) => flow?.edges.find((e) => e.fromPort === port)?.to
    // The three No Operation nodes were added in the original port order.
    expect(byPort('uncertain')).toBe('noop3')
    expect(byPort(single ? 'true' : '1')).toBe('noop1')
    expect(byPort(single ? 'false' : '0')).toBe('noop2')
    await page.reload()
    await node(page, name).locator('.node-tile').dblclick()
    await expect(uncertain).toBeChecked()
    await page.getByRole('button', { name: 'Execute', exact: true }).click()
    await expect(node(page, name).getByRole('img', { name: 'succeeded' })).toBeVisible()
    const email = `viewer-${single ? 'binary' : 'multi'}@example.test`
    const team = createClient(TeamService, transport)
    const invite = await team.invite({ email, role: 'viewer' }, caller)
    await team.redeemInvitation({ token: invite.token, displayName: 'Viewer', password: account.password })
    const viewer = await browser.newPage()
    try {
      await login(viewer, page.url(), email)
      await node(viewer, name).locator('.node-tile').dblclick()
      await expect(viewer.getByRole('checkbox', { name: /uncertain/ })).toBeDisabled()
      await expect(viewer.getByRole('button', { name: /Add question|Find models/ })).toHaveCount(0)
    } finally {
      await viewer.close()
    }
  })
}

test('import both smoke flows, discover and run routed drafts via MCP', async ({ page, baseURL }) => {
  const { caller, auth, credential, flows, transport } = await setup(baseURL, 'Decision fixture')
  const runs = createClient(RunService, transport)
  const credentials = createClient(CredentialService, transport)
  await login(page, '/admin/settings/environments')
  const grant = await auth.issueApiToken(
    {
      name: 'Decision smoke',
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
    for (const file of ['63-ai-yes-no', '64-ai-decide']) {
      await page
        .locator('input[type="file"]')
        .setInputFiles(resolve(import.meta.dirname, `../../examples/node-smoke-tests/${file}.json`))
      await page.getByRole('button', { name: 'Import bundle' }).click()
      await page.getByRole('link', { name: 'Open imported draft' }).click()
      await expect(page).toHaveURL(/\/flows\/[^/]+$/)
      const id = new URL(page.url()).pathname.split('/').at(-1)
      const { flow } = await flows.getFlow({ id }, caller)
      const target = flow?.nodes.find((n) => n.type.startsWith('ai.'))
      if (!target || !flow) throw new Error('Missing decision node')
      const config: unknown = JSON.parse(target.configJson)
      if (!record(config)) throw new Error('Missing config')
      expect(config.credential).toBe(credential.id)
      const type = target.type
      const smoke = await runs.startRun({ flowId: id, draft: flow }, caller)
      const destination = type === 'ai.yesNo' ? 'spam' : 'billing'
      await expect
        .poll(
          async () =>
            (
              await runs.getNodeData(
                {
                  runId: smoke.runId,
                  nodeId: destination,
                  side: DataSide.OUTPUT,
                },
                caller,
              )
            ).total,
        )
        .toBe(1n)
      if (type === 'ai.decide') {
        const draft = {
          ...flow,
          nodes: flow.nodes.map((n) => {
            if (n.id === target.id)
              return { ...n, configJson: JSON.stringify({ ...config, minProbability: 0.95 }) }
            if (n.id === 'review')
              return { ...n, configJson: n.configJson.replace('approver@example.invalid', account.email) }
            return n
          }),
        }
        const { runId } = await runs.startRun({ flowId: id, draft }, caller)
        const task = async () => (await runs.listApprovals({ runId }, caller)).approvals[0]
        await expect.poll(task).toBeDefined()
        await runs.decideApproval(
          { approvalId: (await task()).id, decision: ApprovalDecision.APPROVE },
          caller,
        )
        await expect
          .poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status)
          .toBe('succeeded')
      }
      const details = await mcp('describe_node_type', { type, config })
      expect(details.outputs).toEqual(type === 'ai.yesNo' ? ['true', 'false'] : ['0', '1', 'uncertain'])
      const invalid: Record<string, unknown>[] = [{ ...config, model: '{{ $json }}' }]
      if (type === 'ai.decide')
        invalid.push(
          { ...config, model: 'fixture-decision', routeBy: 'absent' },
          { ...config, model: 'fixture-decision', questions: [] },
        )
      for (const bad of invalid) {
        await expect(mcp('describe_node_type', { type, config: bad })).rejects.toThrow()
        const draft = {
          ...flow,
          nodes: flow.nodes.map((n) => (n.id === target.id ? { ...n, configJson: JSON.stringify(bad) } : n)),
        }
        await expect(runs.startRun({ flowId: id, draft }, caller)).rejects.toThrow()
      }
      const nodes = [
        { id: 'start', type: 'trigger.start', config: {} },
        { id: 'model', type, config },
        { id: 'end', type: 'core.noop', config: {} },
      ]
      const edges = [
        { from: 'start', to: 'model' },
        { from: 'model', from_port: type === 'ai.yesNo' ? 'true' : '1', to: 'end' },
      ]
      const run = await mcp('run_flow', {
        flow_id: id,
        preserves_behavior_versions: true,
        draft: { nodes, edges },
      })
      await expect
        .poll(async () => {
          const status = await mcp('get_run', { id: run.run_id })
          return record(status.run) && status.run.status
        })
        .toBe('succeeded')
      if (typeof run.run_id !== 'string') throw new Error('Missing run ID')
      const result = await runs.getNodeData(
        { runId: run.run_id, nodeId: 'end', side: DataSide.OUTPUT },
        caller,
      )
      expect(result.itemsJson).toContain(type === 'ai.yesNo' ? '"probability":0.95' : '"answer":"billing"')
      const failed = await mcp('run_flow', {
        flow_id: id,
        preserves_behavior_versions: true,
        draft: {
          nodes: nodes.map((n) =>
            n.id === 'model'
              ? { ...n, config: { ...config, model: 'unsupported' }, settings: { onError: 'errorOutput' } }
              : n,
          ),
          edges: [edges[0], { from: 'model', from_port: 'error', to: 'end' }],
        },
      })
      if (typeof failed.run_id !== 'string') throw new Error('Missing error test run')
      const failedId = failed.run_id
      await expect
        .poll(
          async () =>
            (await runs.getNodeData({ runId: failedId, nodeId: 'end', side: DataSide.OUTPUT }, caller))
              .itemsJson,
        )
        .toContain('question types')
      await credentials.setAiBudget({ change: { case: 'budget', value: 0n } }, caller)
      try {
        const { runId } = await runs.startRun({ flowId: id, draft: flow }, caller)
        await expect
          .poll(
            async () =>
              (await runs.getNodeData({ runId, nodeId: target.id, side: DataSide.OUTPUT }, caller)).error,
          )
          .toContain('token budget')
      } finally {
        await credentials.setAiBudget({ change: { case: 'remove', value: true } }, caller)
      }
      await page.goto('/admin/settings/environments')
    }
  } finally {
    await auth.revokeApiToken({ id: grant.metadata?.id }, caller)
  }
})
