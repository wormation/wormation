import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { RunService, DataSide } from '../src/gen/wormation/v1/run_pb'

test('browse an authenticated schema, test one operation and apply the document', async ({ page, baseURL, request }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const origin = 'http://127.0.0.1:18382'
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const { credential } = await createClient(CredentialService, transport).createCredential({
    name: 'GraphQL fixture', type: 'httpBearer', fields: { origin, token: 'graphql-fixture' },
  }, { headers: { Authorization: `Bearer ${token}` } })
  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.locator('input[type="file"]').setInputFiles({
    name: 'graphql.json', mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify({
      name: 'GraphQL test', nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'api', type: 'integration.graphql', x: 300, configJson: JSON.stringify({
          baseUrl: `${origin}/graphql`, credential: credential?.id, operation: 'execute', body: '{}',
        }) },
      ], edges: [{ from: 'start', to: 'api' }],
    })),
  })
  await page.locator('.rm-node').filter({ hasText: 'GraphQL' }).dblclick()
  await page.getByRole('button', { name: 'Open playground' }).click()
  const dialog = page.getByRole('dialog', { name: 'GraphQL playground' })
  await dialog.getByRole('button', { name: 'Query', exact: true }).first().click()
  await dialog.getByTitle('Insert product').click()
  const doc = dialog.getByLabel('GraphQL document', { exact: true })
  await expect(doc).toContainText('product(color: $color)')
  await dialog.getByRole('button', { name: '→ Product' }).click()
  await dialog.getByTitle('Insert name').click()
  await expect(doc).toContainText('name')
  await doc.press('ControlOrMeta+a')
  await page.keyboard.insertText('query { product(color: BL')
  await expect(doc).toHaveText('query { product(color: BL')
  await doc.press('Control+Space')
  await expect(dialog.getByRole('option', { name: /BLUE/ })).toBeVisible()
  await doc.press('Enter')
  await expect(doc).toContainText('BLUE')
  await doc.fill('query Find($color: Color!) { product(color: $color) { name amount } } mutation Add { increment }')
  await dialog.getByLabel('Variables', { exact: true }).fill('{"color":"BLUE"}')
  await dialog.locator('select').selectOption('Find')
  await dialog.getByRole('button', { name: 'Run', exact: true }).click()
  await expect(dialog.getByText('HTTP 200', { exact: false })).toBeVisible()
  await expect(dialog.getByText(/BLUE shirt/)).toContainText('Unavailable')
  await dialog.locator('select').selectOption('Add')
  await dialog.getByRole('button', { name: 'Run', exact: true }).click()
  await page.getByRole('button', { name: 'Cancel', exact: true }).last().click()
  expect(await (await request.get(`${origin}/graphql/count`)).json()).toEqual({ mutations: 0, introspections: 1 })
  await dialog.getByRole('button', { name: 'Run', exact: true }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Run mutation' }).click()
  await expect(dialog.getByText(/"increment": 1/)).toBeVisible()
  expect(await (await request.get(`${origin}/graphql/count`)).json()).toEqual({ mutations: 1, introspections: 1 })
  await dialog.locator('select').selectOption('Find')
  await dialog.getByRole('button', { name: 'Apply to node' }).click()
  await expect(page.getByLabel('GraphQL document', { exact: true })).toContainText('Find')
  await page.getByRole('button', { name: 'Open playground' }).click()
  await doc.fill('query Discard { greeting }')
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  await expect(page.getByLabel('GraphQL document', { exact: true })).toContainText('Find')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  const runs = createClient(RunService, transport)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flowId = new URL(page.url()).pathname.split('/').at(-1)
  const { runId } = await runs.startRun({ flowId, inputJson: '{}' }, caller)
  await expect.poll(async () => (await runs.getNodeData({ runId, nodeId: 'api', side: DataSide.OUTPUT }, caller)).itemsJson).toContain('BLUE shirt')
  await page.reload()
  await page.locator('.rm-node').filter({ hasText: 'GraphQL' }).dblclick()
  await expect(page.getByLabel('GraphQL document', { exact: true })).toContainText('Find')
  await page.locator('#api-credential').click()
  await page.getByRole('option', { name: 'Anonymous' }).click()
  await page.getByRole('button', { name: 'Open playground' }).click()
  await expect(dialog.getByRole('alert')).toContainText('Access denied')
  await expect(dialog.getByRole('navigation', { name: 'Schema explorer' })).toHaveCount(0)
})
