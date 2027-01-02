import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { createTestTransport } from './transport'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
const node = (page: Page) => page.locator('.rm-node').filter({ hasText: 'Screen Text' }).locator('.node-tile')
async function open(page: Page, url: string, email: string) {
  await page.goto(url)
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await node(page).dblclick()
}

test('configure Screen Text from pinned fields and reopen the saved rules', async ({ page, browser, baseURL }) => {
  if (!baseURL) throw Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Screen tickets',
    nodes: [
      { id: 'start', type: 'trigger.start', pinDataJson: JSON.stringify({ main: [
        { messages: [{ content: 'axb' }], text: 'Hello' },
        { messages: [{ content: 'axb' }], text: 'case-123 and case-456' },
        { messages: [{ content: 'a.b' }], text: 'case-123' },
        { messages: [{ content: 'axb' }], text: 'x'.repeat(2001) },
      ] }) },
      { id: 'screen', type: 'core.screenText', x: 300, configJson: JSON.stringify({
        rules: JSON.stringify([{ id: 'old', field: 'text', action: 'block', pattern: 'a\\.b' }]),
      }) },
    ],
    edges: [{ from: 'start', to: 'screen' }],
  } }, caller)
  if (!flow) throw Error('Missing test flow')
  await open(page, `/flows/${flow.id}`, account.email)
  const editor = page.getByRole('region', { name: 'Screening rules' })
  const row = (n: number) => editor.getByRole('group', { name: `Rule ${n}`, exact: true })
  await expect(row(1).getByLabel('Text to match')).toHaveValue('a.b')
  await editor.getByRole('button', { name: 'Remove rule 1' }).press('Enter')
  await expect(editor).toContainText('Add at least one rule')
  await editor.getByText('Use example').click()
  await expect(row(1).getByLabel('Pattern')).toHaveValue('case-[0-9]+')
  await editor.getByText('Add rule', { exact: true }).click()
  await expect(row(2).getByLabel('Input field')).toBeFocused()
  await page.getByTitle('Insert, drag or copy $json.messages[0].content', { exact: true }).click()
  await expect(row(2).getByLabel('Input field')).toHaveValue('messages.0.content')
  await row(2).getByLabel('Text to match').fill('a.b')
  await row(2).getByLabel('Action', { exact: true }).click()
  await page.getByRole('option', { name: 'Block if matched' }).click()
  await editor.getByText('Add rule', { exact: true }).click()
  await row(3).getByLabel('Input field').fill('text')
  await row(3).getByLabel('Action', { exact: true }).click()
  await page.getByRole('option', { name: 'Block if longer than' }).click()
  await row(3).getByLabel('Maximum characters').fill('2000')
  await page.getByRole('button', { name: 'Expand node details' }).click()
  await editor.getByText('Advanced → JSON').click()
  const raw = editor.getByLabel('Screening rules (JSON)')
  expect(JSON.parse(await raw.inputValue())).toEqual([
    { id: 'ticket', field: 'text', action: 'redact', pattern: 'case-[0-9]+' },
    { id: 'rule-1', field: 'messages.0.content', action: 'block', pattern: 'a\\.b' },
    { id: 'rule-2', field: 'text', action: 'maxLength', maxChars: 2000 },
  ])
  await editor.getByText('Back to rules').click()
  await page.getByRole('button', { name: 'Restore sidebar' }).click()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await node(page).dblclick()
  await expect(row(3).getByLabel('Maximum characters')).toHaveValue('2000')
  const testNode = page.getByRole('button', { name: 'Test this node', exact: true })
  await row(1).getByLabel('Pattern').fill('(')
  await testNode.click()
  await expect(row(1).getByRole('alert')).toContainText('invalid or too complex regular expression')
  await row(1).getByLabel('Pattern').fill('case-[0-9]+')
  await testNode.click()
  await expect(page.getByRole('tabpanel', { name: 'Output', exact: true })).toBeVisible()
  const runs = createClient(RunService, transport)
  const [run] = (await runs.listRuns({ flowId: flow.id }, caller)).runs
  if (!run) throw Error('Missing test run')
  const output = async (sourcePort: string): Promise<unknown> => JSON.parse((await runs.getNodeData({
    runId: run.id, nodeId: 'screen', side: DataSide.OUTPUT, sourceNodeId: 'screen', sourcePort,
  }, caller)).itemsJson)
  expect(await output('pass')).toEqual([{ item: { messages: [{ content: 'axb' }], text: 'Hello' }, ruleIds: [] }])
  expect(await output('redacted')).toEqual([{
    item: { messages: [{ content: 'axb' }], text: '[REDACTED] and [REDACTED]' }, ruleIds: ['ticket'],
  }])
  expect(await output('blocked')).toEqual([{ ruleIds: ['rule-1'] }, { ruleIds: ['rule-2'] }])
  await page.getByRole('tab', { name: 'Parameters' }).click()
  await editor.getByRole('button', { name: 'Remove rule 2' }).press('Enter')
  await expect(row(2).getByLabel('Rule ID')).toHaveValue('rule-2')
  await page.getByRole('group', { name: 'Canvas history' }).getByRole('button', { name: 'Undo' }).click()
  await expect(row(2).getByLabel('Text to match')).toHaveValue('a.b')
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(editor).toBeVisible()
  expect(await editor.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)

  const team = createClient(TeamService, transport)
  const email = 'screen-viewer@example.test'
  const invitation = await team.invite({ email, role: 'viewer' }, caller)
  await team.redeemInvitation({ token: invitation.token, displayName: 'Screen viewer', password: account.password })
  const viewer = await browser.newPage()
  try {
    await open(viewer, page.url(), email)
    await expect(viewer.getByLabel('Maximum characters')).not.toBeEditable()
    await expect(viewer.getByRole('button', { name: /Add rule|Remove rule/ })).toHaveCount(0)
  } finally {
    await viewer.close()
  }
})
