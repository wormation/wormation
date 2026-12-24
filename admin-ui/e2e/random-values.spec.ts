import { readFile } from 'node:fs/promises'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

test('create random values, page offsets and samples, and find them in the expression editor', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Missing test base URL')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const bundleJson = await readFile(new URL('../../examples/node-smoke-tests/74-random-values-and-ranges.json', import.meta.url), 'utf8')
  const { flowIds: [flowId] } = await createClient(VersionService, transport).importBundle({ bundleJson }, caller)
  if (!flowId) throw new Error('Missing imported flow')

  const { flow: draft } = await createClient(FlowService, transport).getFlow({ id: flowId }, caller)
  if (!draft) throw new Error('Missing imported draft')
  const runs = createClient(RunService, transport)
  const execute = async () => {
    const { runId } = await runs.startRun({ flowId, draft, inputJson: '{}' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 15_000 }).toBe('succeeded')
    return async (nodeId: string, port = 'main') => JSON.parse(
      (await runs.getNodeData({ runId, nodeId, side: DataSide.OUTPUT, sourceNodeId: nodeId, sourcePort: port, limit: 100 }, caller)).itemsJson,
    ) as Record<string, unknown>[]
  }
  const first = await execute()
  const second = await execute()
  const [values] = await first('values')
  const [again] = await second('values')
  expect(values?.code).toMatch(/^\d{6}$/)
  expect(values?.token).toMatch(/^[\w-]{43}$/)
  expect(values?.eventId).toMatch(/^[\da-f]{8}-[\da-f]{4}-7/)
  for (const field of ['id', 'eventId', 'token', 'tokenHash']) expect(values?.[field]).not.toBe(again?.[field])
  expect((await first('pages')).map(item => item.offset)).toEqual([0, 100, 200])
  expect(await first('sample', 'true')).toHaveLength(10)
  expect(await first('split', '0')).toHaveLength(70)
  expect(await first('split', '1')).toHaveLength(20)
  expect(await first('split', 'fallback')).toHaveLength(10)

  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByRole('button', { name: 'New flow', exact: true })).toBeVisible()
  await page.goto(`/flows/${flowId}`)
  await page.locator('.vue-flow__node[data-id="total"]').dblclick()
  await page.getByRole('button', { name: 'Expand expression and preview' }).last().click()
  const dialog = page.getByRole('dialog', { name: 'Edit expression' })
  const editor = dialog.locator('.cm-content')
  await editor.fill('{{ range(0, 250, 100) }}')
  await expect(dialog.locator('pre')).toContainText('200')
  await editor.fill('{{ range(5, 1) }}')
  await expect(dialog.getByText(/use a negative step to count down/)).toBeVisible()
  await editor.fill('{{ hash("abc", "sha256", "")')
  await editor.press('ArrowLeft')
  await editor.press('ArrowLeft')
  await editor.press('Control+Space')
  await expect(page.getByRole('option', { name: 'base64url', exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await editor.fill('')
  await dialog.getByRole('button', { name: 'Help', exact: true }).click()
  await dialog.getByPlaceholder(/15 minutes ago/).fill('One-time code')
  await dialog.getByPlaceholder(/15 minutes ago/).press('Enter')
  await expect(editor).toContainText('randomString(6, "digits")')
  await expect(dialog.locator('pre')).toHaveText(/^"?\d{6}"?$/)
})
