import { fileURLToPath } from 'node:url'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

test('repair imported credentials and inspect other node configuration errors', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const login = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${login.token}` } }
  await page.goto('/admin/settings/environments')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const file = page.locator('input[type="file"]')
  await file.setInputFiles(fileURLToPath(new URL('../../examples/agent-skills/order-support.json', import.meta.url)))
  await page.getByRole('button', { name: 'Import bundle' }).click()
  await page.getByRole('link', { name: 'Open imported draft' }).click()
  const warnings = page.getByRole('img', { name: /^Configuration warning:/ })
  await expect(warnings).toHaveCount(1)
  await expect(warnings).toHaveAccessibleName(/Order support model/)
  const flowId = new URL(page.url()).pathname.split('/').at(-1)
  if (!flowId) throw new Error('Missing flow ID')
  await expect(createClient(RunService, transport).startRun({ flowId }, caller)).rejects.toThrow(/credential/)
  await expect(createClient(VersionService, transport).publishFlow({ flowId, expectedDraftVersion: 1n }, caller)).rejects.toThrow(/credential/)
  await createClient(CredentialService, transport).createCredential({
    name: 'Local repair model', type: 'openAiApi', fields: { apiKey: 'fixture-only' },
  }, caller)
  await warnings.dblclick()
  await expect(page.getByText(/Check configuration:.*Order support model/)).toBeVisible()
  await expect(page.getByLabel('Repair an invalid final result')).toBeChecked()
  await page.locator('#agent-credential').click()
  await page.getByRole('option', { name: 'Local repair model' }).click()
  await expect(warnings).toHaveCount(0)
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByText('Saved', { exact: true }).first()).toBeVisible()
  await page.reload()
  await expect(page.locator('.rm-node')).toHaveCount(2)
  await expect(createClient(VersionService, transport).publishFlow({ flowId, expectedDraftVersion: 2n }, caller)).resolves.toBeDefined()
  await expect(warnings).toHaveCount(0)

  await page.goto('/flows')
  await file.setInputFiles({
    name: 'broken.json', mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify({
      name: 'HTTP repair', nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'request', type: 'core.http', x: 300, configJson: '{"url":"broken"}' },
        { id: 'auth', type: 'core.http', x: 600, configJson: '{"url":"https://example.test","authMode":"credential","credential":"00000000-0000-0000-0000-000000000001"}' },
      ], edges: [{ from: 'start', to: 'request' }, { from: 'request', to: 'auth' }],
    })),
  })
  await expect(warnings).toHaveCount(2)
  await page.getByRole('img', { name: /Configuration warning:.*URL/ }).dblclick()
  await page.locator('#request-url').fill('https://example.test')
  await expect(warnings).toHaveCount(1)
  await expect(warnings).toHaveAccessibleName(/credential/)
})
