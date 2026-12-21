import { readFile } from 'node:fs/promises'
import { createClient } from '@connectrpc/connect'
import { chooseFlowAction } from './flowActions'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

test('execute Markdown round trip and a custom source in the editor', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const runs = createClient(RunService, transport)
  const bundleJson = await readFile('../examples/node-smoke-tests/54-markdown-to-html.json', 'utf8')
  const { flowIds: [id] } = await createClient(VersionService, transport).importBundle({ bundleJson }, caller)
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: 'Render body', nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' },
      { id: 'render', type: 'core.markdownToHtml', x: 290, configJson: '{"markdown":"{{ $json.body }}"}' }],
    edges: [{ from: 'start', to: 'render' }],
  } }, caller)
  if (!id || !flow) throw new Error('Missing flow')
  await page.goto(`/flows/${id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  async function output(flowId: string) {
    const latest = async () => (await runs.listRuns({ flowId }, caller)).runs[0]
    await expect.poll(async () => (await latest())?.status).toBe('succeeded')
    return (await runs.getNodeData({ runId: (await latest())?.id, nodeId: 'render', side: DataSide.OUTPUT }, caller)).itemsJson
  }
  await page.getByRole('button', { name: 'Execute', exact: true }).click()
  const html = await output(id)
  expect(html).toContain('<h1>News</h1>')
  expect(html).toContain('<em>today</em>')
  expect(html).toContain('https://example.org/')
  await page.goto(`/flows/${flow.id}`)
  await chooseFlowAction(page, 'Run input…')
  const input = page.getByRole('dialog', { name: 'Run input' })
  await input.getByLabel('Run input JSON').fill('{"body":"Hello **world**"}')
  await input.getByRole('button', { name: 'Execute', exact: true }).click()
  expect(JSON.parse(await output(flow.id))).toEqual([{ html: '<p>Hello <strong>world</strong></p>\n' }])
})
