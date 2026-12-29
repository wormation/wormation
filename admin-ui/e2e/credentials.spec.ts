import { once } from 'node:events'
import { createServer } from 'node:http'
import { create, toBinary, toJsonString } from '@bufbuild/protobuf'
import { Code, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { grpcSuccess } from './grpc'
import { expect, test, type Page } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialSchema, CredentialSecretStorage, CredentialService, ListCredentialsResponseSchema, ListCredentialTypesResponseSchema, ListOAuthAppsResponseSchema } from '../src/gen/wormation/v1/credential_pb'
import { FlowNodeSchema, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { GetRunResponseSchema, RunService } from '../src/gen/wormation/v1/run_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

const admin = { email: 'smoke@example.test', password: 'browser-smoke-password' }

async function signIn(page: Page, account = admin) {
  await page.goto('/credentials')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Credentials', exact: true })).toBeVisible()
}

test('browse credential folders, follow saved flow references, and read Credentials Help', async ({ page, browser, baseURL }) => {
  if (!baseURL) throw new Error('Expected the Playwright base URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login(admin)
  const options = { headers: { Authorization: `Bearer ${token}` } }
  const credentials = createClient(CredentialService, transport)
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const apiFields = { origin: 'https://inventory.example.test' }
  const local = await credentials.createCredential({
    name: 'Inventory local', type: 'httpBearer', fields: { ...apiFields, token: 'fixture-only-token' },
  }, options)
  const external = await credentials.createCredential({
    name: 'Inventory external', type: 'httpBearer', fields: apiFields, externalFields: { token: 'inventory-token' },
  }, options)
  const mixed = await credentials.createCredential({
    name: 'Inventory objects', type: 's3',
    fields: { baseUrl: 'https://objects.example.test', bucket: 'objects', region: 'us-east-1', accessKeyId: 'fixture-only-key' },
    externalFields: { secretAccessKey: 'inventory-objects' },
  }, options)
  const noSecret = await credentials.createCredential({
    name: 'Inventory broker', type: 'mqtt', fields: { host: 'broker.example.test' },
  }, options)
  if (!local.credential || !external.credential || !mixed.credential || !noSecret.credential) {
    throw new Error('Expected the seeded credentials')
  }
  const localId = local.credential.id
  const externalId = external.credential.id
  expect(mixed.credential.secretStorage).toBe(CredentialSecretStorage.MIXED)
  expect(noSecret.credential.secretStorage).toBe(CredentialSecretStorage.NONE)
  expect(local.credential.flowCount).toBeUndefined()
  expect(JSON.stringify(local.credential)).not.toContain('fixture-only-token')
  const limited = await auth.issueApiToken({ name: 'Inventory metadata only', scopes: ['credentials:read'] }, options)
  const limitedOptions = { headers: { Authorization: `Bearer ${limited.token}` } }
  const picker = await credentials.listCredentials({}, limitedOptions)
  expect(picker.credentials.find(({ id }) => id === localId)?.secretStorage).toBe(CredentialSecretStorage.LOCAL)
  expect(picker.credentials.every(({ flowCount }) => flowCount === undefined)).toBe(true)
  await expect(credentials.listCredentials({ includeUsage: true }, limitedOptions))
    .rejects.toMatchObject({ code: Code.PermissionDenied })
  await expect(credentials.listCredentialFlows({ credentialId: localId }, limitedOptions))
    .rejects.toMatchObject({ code: Code.PermissionDenied })
  const replacement = { fields: { origin: 'https://other.invalid', token: 'replacement' }, expectedUpdatedAt: local.credential.updatedAt }
  await expect(credentials.updateCredential({ id: localId, ...replacement }, limitedOptions))
    .rejects.toMatchObject({ code: Code.PermissionDenied })
  await expect(credentials.testDraftCredential({ type: 'httpBearer', credentialId: localId, ...replacement }, limitedOptions))
    .rejects.toMatchObject({ code: Code.PermissionDenied })

  const start = { id: 'start', type: 'trigger.start', configJson: '{}' }
  function httpNode(id: string, credential: string, disabled = false) {
    return {
      id, type: 'core.http', disabled,
      configJson: JSON.stringify({ url: `${apiFields.origin}/items`, authMode: 'credential', credential }),
    }
  }
  async function saveFlow(name: string, credential: string) {
    const saved = await flows.saveFlow({
      flow: {
        name,
        nodes: [start, httpNode('first', credential), httpNode('second', credential, true)],
        edges: [{ from: 'start', to: 'first' }, { from: 'first', to: 'second' }],
      },
    }, options)
    if (!saved.flow) throw new Error('Expected the saved flow')
    return saved.flow
  }
  const first = await saveFlow('Inventory intake', localId)
  await versions.publishFlow({ flowId: first.id, expectedDraftVersion: first.draftVersion }, options)
  const removal = await flows.saveFlow({
    flow: { ...first, nodes: [create(FlowNodeSchema, start)], edges: [] },
    expectedDraftVersion: first.draftVersion,
  }, options)
  if (!removal.flow) throw new Error('Expected the updated flow')

  await signIn(page)
  const table = page.getByRole('table')
  const group = table.getByRole('button', { name: 'HTTP Bearer', exact: true })
  const localRow = table.getByRole('row').filter({ hasText: 'Inventory local' })
  const externalRow = table.getByRole('row').filter({ hasText: 'Inventory external' })
  const brokerGroup = table.getByRole('button', { name: 'MQTT', exact: true })
  const objectsGroup = table.getByRole('button', { name: 'S3-compatible storage', exact: true })
  for (const folder of [group, brokerGroup, objectsGroup]) {
    await expect(folder).toHaveAttribute('aria-expanded', 'false')
  }
  await expect(localRow).toBeHidden()
  const headers = table.getByRole('columnheader')
  await expect(headers).toHaveCount(0)
  const headerBounds = () => headers.evaluateAll((elements) =>
    elements.map((header) => {
      const { x, width } = header.getBoundingClientRect()
      return { x, width }
    }),
  )
  await group.press('Enter')
  await expect(headers).toHaveCount(5)
  const folderHeaderBounds = await headerBounds()
  await brokerGroup.click()
  await objectsGroup.click()
  await expect(localRow).toContainText('Stored in Wormation')
  await expect(externalRow).toContainText('External secret')
  await expect(externalRow).toContainText('No flow references')
  await expect(table.getByRole('row').filter({ hasText: 'Inventory broker' })).toContainText('No secret stored')
  await expect(table.getByRole('row').filter({ hasText: 'Inventory objects' })).toContainText('Mixed')
  await expect(headers).toHaveCount(15)
  const expandedHeaderBounds = [...folderHeaderBounds, ...folderHeaderBounds, ...folderHeaderBounds]
  expect(await headerBounds()).toEqual(expandedHeaderBounds)
  await group.press('Enter')
  await expect(localRow).toBeHidden()
  await expect(headers).toHaveCount(10)
  await page.getByRole('searchbox').fill('Inventory local')
  await expect(localRow).toBeVisible()
  await expect(externalRow).toBeHidden()
  await page.getByRole('button', { name: 'Clear filters' }).click()
  await expect(group).toHaveAttribute('aria-expanded', 'false')
  await group.press('Space')

  const details = table.getByRole('button', { name: '1 flow using Inventory local' })
  await details.click()
  const flow = page.getByRole('link', { name: 'Inventory intake' })
  await expect(flow).toHaveAttribute('href', `/flows/${first.id}`)
  await expect(table.getByRole('row').filter({ has: flow })).toContainText('Published')
  expect(await headerBounds()).toEqual(expandedHeaderBounds)
  await flow.press('Enter')
  await expect(page).toHaveURL(new RegExp(`/flows/${first.id}$`))
  await expect(page.getByRole('textbox', { name: 'Flow name' })).toHaveValue('Inventory intake')
  await page.goBack()

  const listPath = '**/wormation.v1.CredentialService/ListCredentials'
  await page.route(listPath, (route) => route.fulfill({ status: 503 }), { times: 1 })
  await page.reload()
  await expect(page.getByRole('alert')).toContainText('Could not load credentials')
  await page.getByRole('button', { name: 'Retry' }).click()
  await expect(group).toHaveAttribute('aria-expanded', 'true')
  const usagePath = '**/wormation.v1.CredentialService/ListCredentialFlows'
  await page.route(usagePath, (route) => route.fulfill({ status: 503 }), { times: 1 })
  await details.click()
  await expect(table.getByRole('alert')).toHaveText('Could not load flows.')
  await expect(localRow).not.toContainText('No flow references')
  await table.getByRole('button', { name: 'Retry' }).click()
  await expect(flow).toBeVisible()

  await page.getByRole('combobox', { name: 'Filter by flow usage' }).click()
  await page.getByRole('option', { name: 'No flow references', exact: true }).click()
  await expect(localRow).toBeHidden()
  await page.getByRole('combobox', { name: 'Filter by secret storage' }).click()
  await page.getByRole('option', { name: 'External secret', exact: true }).click()
  await page.getByText('Flat list', { exact: true }).click()
  await expect(externalRow).toContainText('HTTP Bearer')
  await expect(group).toBeHidden()
  await expect(headers).toHaveCount(5)
  await page.goBack()
  await expect(group).toBeVisible()
  await expect(page).toHaveURL(/usage=unused&storage=external$/)

  await page.setViewportSize({ width: 360, height: 740 })
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' })
  await expect(externalRow.getByText('External secret')).toBeVisible()
  await expect(externalRow.getByText('No flow references')).toBeVisible()
  expect(await table.evaluate((element) => element.scrollWidth)).toBeLessThanOrEqual(360)
  const help = page.getByRole('link', { name: 'Help', exact: true })
  await help.click()
  const guide = page.getByRole('dialog', { name: 'User Guide' })
  await expect(guide.getByRole('heading', { name: 'Find credentials and the flows that use them' })).toBeVisible()
  await expect(guide.getByRole('heading', { name: 'Check where secrets are stored' })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(help).toBeFocused()

  await versions.publishFlow({
    flowId: first.id, expectedDraftVersion: removal.flow.draftVersion, expectedPublishedVersion: first.draftVersion,
  }, options)
  await page.goto('/credentials?usage=unused')
  await expect(localRow).toContainText('No flow references')
  await expect(externalRow).toContainText('No flow references')
  await saveFlow('Inventory reference added after viewing', externalId)
  await externalRow.getByRole('button', { name: 'Actions for credential Inventory external' }).click()
  await page.getByRole('menuitem', { name: 'Delete', exact: true }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Delete credential' }).click()
  const inUse = page.getByRole('alertdialog', { name: 'This credential is in use' })
  await expect(inUse).toBeVisible()
  await inUse.getByRole('button', { name: 'Cancel' }).click()

  const team = createClient(TeamService, transport)
  const editor = { email: 'credential-inventory-editor@example.test', password: 'inventory-fixture-password' }
  const invite = await team.invite({ email: editor.email, role: 'editor' }, options)
  await team.redeemInvitation({ token: invite.token, displayName: 'Inventory editor', password: editor.password })
  const context = await browser.newContext({ baseURL })
  try {
    const editorPage = await context.newPage()
    await signIn(editorPage, editor)
    await editorPage.getByRole('button', { name: 'HTTP Bearer', exact: true }).click()
    await expect(editorPage.getByRole('button', { name: 'New credential' })).toBeHidden()
    await expect(editorPage.getByRole('button', { name: 'Actions for credential Inventory external' })).toBeHidden()
    await editorPage.getByRole('button', { name: '1 flow using Inventory external' }).click()
    await expect(editorPage.getByRole('link', { name: 'Inventory reference added after viewing' })).toBeVisible()
  } finally {
    await context.close()
  }
})

test('edit OpenAI-compatible Base URL without forwarding the saved key or replacing the flow reference', async ({ page, baseURL, request }) => {
  if (!baseURL) throw new Error('Expected the Playwright base URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const { token } = await auth.login(admin)
  const options = { headers: { Authorization: `Bearer ${token}` } }
  const client = createClient(CredentialService, transport)
  const runs = createClient(RunService, transport)
  const fixtureKeys = /(?:first|second)-fixture/
  const requests: string[] = []
  const providers = ['first', 'second'].map(name => createServer((req, res) => {
    req.resume()
    const matches = req.headers.authorization === `Bearer ${name}-fixture`
    requests.push(`${name}:${req.url}:${matches ? 'ok' : 'wrong key'}`)
    res.writeHead(matches ? 200 : 401, { 'Content-Type': 'application/json' }).end(JSON.stringify({
      data: [{ id: 'fixture' }], choices: [{ message: { content: '{"qty":2}' } }],
    }))
  }))
  try {
    const [first, second] = await Promise.all(providers.map(async server => {
      server.listen(0, '127.0.0.1')
      await once(server, 'listening')
      const address = server.address()
      if (!address || typeof address === 'string') throw new Error('Missing fixture address')
      return `http://127.0.0.1:${address.port}/v1`
    }))
    if (!first || !second) throw new Error('Expected two providers')
    const { credential } = await client.createCredential({
      name: 'Editable AI', type: 'openAiApi',
      fields: { apiKey: 'first-fixture', baseUrl: first, model: 'fixture', inputPricePerMillion: '2' },
    }, options)
    if (!credential) throw new Error('Expected a credential')
    const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
      name: 'Editable provider', nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' }, {
        id: 'extract', type: 'ai.extract', x: 300, configJson: JSON.stringify({
          credential: credential.id, prompt: 'Quantity 2',
          outputSchema: { type: 'object', properties: { qty: { type: 'integer' } }, required: ['qty'], additionalProperties: false },
        }),
      }], edges: [{ from: 'start', to: 'extract' }],
    } }, options)
    if (!flow) throw new Error('Expected a flow')
    const run = async (provider: string) => {
      const { runId } = await runs.startRun({ flowId: flow.id }, options)
      await expect.poll(async () => (await runs.getRun({ runId }, options)).state?.run?.status).toBe('succeeded')
      expect(toJsonString(GetRunResponseSchema, await runs.getRun({ runId }, options))).not.toMatch(fixtureKeys)
      expect(requests).toContain(`${provider}:/v1/chat/completions:ok`)
    }
    await signIn(page)
    await page.goto(`/credentials?credential=${credential.id}`)
    await page.getByRole('button', { name: 'Actions for credential Editable AI' }).click()
    await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: 'Edit credential' })
    const url = dialog.locator('#credential-baseUrl')
    const key = dialog.locator('#credential-apiKey')
    await expect(url).toHaveValue(first)
    await expect(key).toHaveValue('')
    await url.fill('')
    await expect(key).toHaveAttribute('required')
    await url.fill(`${first}/other`)
    await expect(key).toHaveAttribute('required')
    await url.fill(first)
    await expect(key).not.toHaveAttribute('required')
    await url.fill(`${first}/`)
    await expect(key).not.toHaveAttribute('required')
    await url.fill(second)
    await dialog.getByRole('button', { name: 'Test connection' }).click()
    await expect(dialog.getByRole('status')).toContainText('re-enter API key')
    expect(requests).toEqual([])
    await key.fill('second-fixture')
    await dialog.getByRole('button', { name: 'Test connection' }).click()
    await expect(dialog.getByRole('status')).toContainText('Connection test passed')
    expect(requests).toEqual(['second:/v1/models:ok'])
    await url.fill(`${second}?invalid=1`)
    await expect(dialog.getByText('Connection test passed')).toHaveCount(0)
    await dialog.getByRole('button', { name: 'Save credential' }).click()
    await expect(dialog.getByRole('alert')).toContainText('Base URL')
    await expect(dialog.getByRole('alert')).not.toContainText('second-fixture')
    await expect(dialog).toBeVisible()
    await dialog.getByRole('button', { name: 'Cancel' }).click()
    await run('first')
    await page.goto(`/flows/${flow.id}`)
    await page.locator('.rm-node').filter({ hasText: 'AI Extract' }).locator('.node-tile').dblclick()
    const edit = page.getByRole('button', { name: 'Edit credential', exact: true })
    await edit.click()
    await expect(url).toHaveValue(first)
    await expect(key).toHaveValue('')
    await url.fill(second)
    await key.fill('second-fixture')
    await dialog.getByRole('button', { name: 'Save credential' }).click()
    await expect(dialog).toBeHidden()
    await edit.click()
    await expect(url).toHaveValue(second)
    await expect(key).toHaveValue('')
    const inventory = (await client.listCredentials({}, options)).credentials
    const saved = inventory.find(c => c.id === credential.id)
    if (!saved) throw new Error('The saved credential ID changed')
    expect(saved.publicMeta).toMatchObject({ baseUrl: second, model: 'fixture', inputPricePerMillion: '2' })
    expect(toJsonString(CredentialSchema, saved)).not.toMatch(fixtureKeys)
    const { bundleJson } = await createClient(VersionService, transport).exportBundle({ flowIds: [flow.id] }, options)
    expect(bundleJson).not.toMatch(fixtureKeys)
    const grant = await auth.issueApiToken({ name: 'Check credential metadata', scopes: ['credentials:read'] }, options)
    try {
      let found = false
      for (let offset = 0; offset < inventory.length && !found; offset += 10) {
        const reply = await request.post('/mcp', {
          headers: { Authorization: `Bearer ${grant.token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
          data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: {
            name: 'list_credentials', arguments: { offset, limit: 10 },
          } },
        })
        const text = await reply.text()
        expect(text).not.toMatch(fixtureKeys)
        found = text.includes(credential.id)
      }
      expect(found).toBe(true)
    } finally {
      await auth.revokeApiToken({ id: grant.metadata?.id }, options)
    }
    const { jobId } = await client.beginModelList({ id: credential.id }, options)
    let models: string[] = []
    for await (const { job } of client.watchCredentialJob({ jobId }, options)) {
      if (job?.status === 'succeeded') models = job.models
    }
    expect(models).toContain('fixture')
    await run('second')
    expect(requests.some(r => r.includes('wrong key'))).toBe(false)

    // Saving a cleared URL restores the default. Do not send a test request to the public provider.
    const revision = { id: credential.id, expectedUpdatedAt: saved.updatedAt }
    await expect(client.updateCredential({ ...revision, fields: { baseUrl: '', apiKey: '••••••' } }, options))
      .rejects.toMatchObject({ code: Code.InvalidArgument })
    const { credential: cleared } = await client.updateCredential({
      ...revision, fields: { baseUrl: '', apiKey: 'default-fixture' },
    }, options)
    if (!cleared) throw new Error('Missing credential after restoring the default URL')
    expect(cleared.publicMeta.baseUrl).toBe('')
    const { credential: equivalent } = await client.updateCredential({
      id: cleared.id, expectedUpdatedAt: cleared.updatedAt, fields: { baseUrl: 'https://api.openai.com/v1', model: 'changed' },
    }, options)
    expect(equivalent?.publicMeta.model).toBe('changed')
    expect(equivalent?.id).toBe(credential.id)
  } finally {
    providers.forEach(server => server.close())
  }
})

test('edit MQTT TLS on the saved credential without reusing its password', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the Playwright base URL')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(admin)
  const options = { headers: { Authorization: `Bearer ${token}` } }
  const client = createClient(CredentialService, transport)
  const { credential } = await client.createCredential({
    name: 'MQTT transport test', type: 'mqtt',
    fields: { host: 'broker.example.test', port: '1883', protocolVersion: '3.1', username: 'reader', password: 'fixture-only' },
  }, options)
  if (!credential) throw new Error('Expected a saved MQTT credential')
  await signIn(page)
  await page.getByRole('button', { name: 'MQTT', exact: true }).click()
  await page.getByRole('button', { name: 'Actions for credential MQTT transport test' }).click()
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Edit credential' })
  await expect(dialog.getByLabel('Host', { exact: true })).toBeEditable()
  await expect(dialog.getByLabel('Port', { exact: true })).toBeEditable()
  const tls = dialog.locator('#credential-tls')
  await expect(tls).toContainText('Verify certificate and hostname')
  await tls.click()
  await page.getByRole('option', { name: 'Disable TLS (unencrypted)' }).click()
  await dialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(dialog.getByRole('status')).toContainText('re-enter Password')
  await dialog.getByLabel('Password', { exact: true }).fill('fresh-fixture-only')
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog).toBeHidden()
  const { credentials } = await client.listCredentials({}, options)
  expect(credentials.find(c => c.id === credential.id)?.publicMeta).toMatchObject({
    host: 'broker.example.test', port: '1883', protocolVersion: '3.1', tls: 'disable',
  })
})

test('test connections before saving and while editing a credential', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the Playwright base URL')
  await signIn(page)
  const fixtureOrigin = 'http://127.0.0.1:18382'
  await page.getByRole('button', { name: 'New credential' }).click()
  const dialog = page.getByRole('dialog', { name: 'New credential' })
  await dialog.getByLabel('Name').fill('Draft tested API')
  await dialog.getByRole('combobox', { name: 'Type' }).click()
  await page.getByRole('option', { name: 'HTTP Bearer', exact: true }).click()
  await dialog.getByLabel('Allowed origin').fill(fixtureOrigin)
  await dialog.getByLabel('Bearer token', { exact: true }).fill('wrong-token')
  await dialog.getByLabel('Test URL or path (optional)').fill(`${fixtureOrigin}/auth-check`)

  await dialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(dialog.getByRole('status')).toContainText('Connection test failed')
  await expect(dialog.getByRole('status')).toContainText('401')

  // Editing a field clears the previous test result.
  await dialog.getByLabel('Bearer token', { exact: true }).fill('fixture-valid-token')
  await expect(dialog.getByRole('status')).toHaveCount(0)

  await dialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(dialog.getByRole('status')).toContainText('Connection test passed')

  // Save only after the pre-save connection test passed.
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog).toBeHidden()

  const table = page.getByRole('table')
  const group = table.getByRole('button', { name: 'HTTP Bearer', exact: true })
  if (await group.getAttribute('aria-expanded') !== 'true') await group.click()
  const row = table.getByRole('row').filter({ hasText: 'Draft tested API' })
  await expect(row).toBeVisible()

  // Edit without saving: test a bad replacement secret, cancel, then verify saved secret still passes.
  await row.getByRole('button', { name: 'Actions for credential Draft tested API' }).click()
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
  const editDialog = page.getByRole('dialog', { name: 'Edit credential' })
  const endpoint = editDialog.getByLabel('Test URL or path (optional)')
  await expect(endpoint).toHaveValue('/auth-check')
  await endpoint.fill('https://other.example/auth-check')
  await editDialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(editDialog.getByRole('status')).toContainText(`Use a test URL on ${fixtureOrigin}`)
  await endpoint.fill(`${fixtureOrigin}/auth-check`)
  await editDialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(editDialog.getByRole('status')).toContainText('Connection test passed')
  await editDialog.getByLabel('Bearer token', { exact: true }).fill('still-wrong')
  await editDialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(editDialog.getByRole('status')).toContainText('Connection test failed')
  await editDialog.getByRole('button', { name: 'Cancel' }).click()
  await expect(editDialog).toBeHidden()

  await row.getByRole('button', { name: 'Actions for credential Draft tested API' }).click()
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
  await editDialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(editDialog.getByRole('status')).toContainText('Connection test passed')
  await editDialog.getByRole('button', { name: 'Cancel' }).click()
})

test('keep legacy edits separate from plugin and provider credential choices', async ({ page }) => {
  const saved = create(ListCredentialsResponseSchema, { credentials: [{
    id: 'legacy', name: 'Existing bot', type: 'telegramBot',
    publicMeta: { origin: 'https://api.telegram.org', presetId: 'telegram-bot' },
    editType: {
      type: 'telegramBot', displayName: 'Telegram Bot (legacy)', testable: true,
      fields: [
        { name: 'origin', label: 'Allowed origin', editPolicy: 'locked', lockReason: 'Fixed destination' },
        { name: 'token', label: 'Bot token', secret: true, editPolicy: 'secret' },
      ],
    },
  }] })
  const catalog = create(ListCredentialTypesResponseSchema, { types: [
    { type: 'httpBearer', displayName: 'HTTP Bearer' },
    { type: 'plugin:bot', displayName: 'Telegram Bot · telegram 0.2.0', pluginPackage: 'telegram' },
    { type: 'plugin:commerce', displayName: 'Adobe Commerce', pluginPackage: 'adobe-commerce', credentialProvider: true },
    { type: 'plugin:calendar', displayName: 'Google · Calendar', pluginPackage: 'google-calendar',
      fields: [{ name: 'access', label: 'Access', required: true, defaultValue: 'read', editPolicy: 'locked',
        options: [{ value: 'read', label: 'Read only' }, { value: 'edit', label: 'Read and write' }] }] },
    { type: 'plugin:commerce-consumer', displayName: 'Commerce consumer', pluginPackage: 'commerce', providerType: 'plugin:commerce' },
    { type: 'plugin:blocked', displayName: 'Disabled plugin', pluginPackage: 'disabled', unavailable: true },
  ] })
  await page.route('**/wormation.v1.CredentialService/ListCredentials', route => grpcSuccess(route, toBinary(ListCredentialsResponseSchema, saved)))
  await page.route('**/wormation.v1.CredentialService/ListCredentialTypes', route => grpcSuccess(route, toBinary(ListCredentialTypesResponseSchema, catalog)))
  await signIn(page)
  await page.getByRole('button', { name: 'Telegram Bot (legacy)', exact: true }).click()
  await page.getByRole('button', { name: 'Actions for credential Existing bot' }).click()
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByLabel('Allowed origin')).toBeDisabled()
  await expect(dialog.getByLabel('Bot token', { exact: true })).toBeEnabled()
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  await page.getByRole('button', { name: 'New credential' }).click()
  await dialog.getByRole('combobox', { name: 'Type' }).click()
  const list = page.getByRole('listbox')
  for (const label of ['Plugin credentials', 'Credential providers', 'Generic & infrastructure']) {
    await expect(list.getByText(label, { exact: true })).toBeVisible()
  }
  await expect(list.getByRole('option')).toHaveText(['Telegram Bot · telegram 0.2.0', 'Google · Calendar', 'Adobe Commerce', 'HTTP Bearer'])
  await list.getByRole('option', { name: 'Google · Calendar' }).click()
  const access = dialog.locator('#credential-access')
  await expect(access).toHaveText('Read only')
  await access.click()
  await page.getByRole('option', { name: 'Read and write' }).click()
  await expect(access).toHaveText('Read and write')
})

test('Calendar offers only matching Google apps and keeps the selected access', async ({ page }) => {
  const catalog = create(ListCredentialTypesResponseSchema, {
    oauthRedirectUri: 'http://127.0.0.1:18380/oauth/callback',
    types: [{
      type: 'plugin:calendar', displayName: 'Google · Calendar', pluginPackage: 'google-calendar',
      pluginOrigin: 'https://www.googleapis.com', authorizationCode: true, oauthAppProvider: 'google',
      fields: [
        { name: 'access', label: 'Access', required: true, defaultValue: 'read', editPolicy: 'locked',
          options: [{ value: 'read', label: 'Read only' }, { value: 'edit', label: 'Read and write' }] },
        { name: 'client_id', label: 'Client ID', required: true },
        { name: 'client_secret', label: 'Client secret', secret: true, required: true },
      ],
    }],
  })
  const apps = create(ListOAuthAppsResponseSchema, { apps: [
    { id: 'other', providerId: 'custom', name: 'Other client' },
    { id: 'stale', providerId: 'google', name: 'Old client', encryptionKeyMismatch: true },
    { id: 'shared', providerId: 'google', name: 'Team Google client' },
  ] })
  await page.route('**/wormation.v1.CredentialService/ListOAuthApps', route => grpcSuccess(route, toBinary(ListOAuthAppsResponseSchema, apps)))
  await page.route('**/wormation.v1.CredentialService/ListCredentialTypes', route => grpcSuccess(route, toBinary(ListCredentialTypesResponseSchema, catalog)))
  await signIn(page)
  await page.getByRole('button', { name: 'New credential' }).click()
  const dialog = page.getByRole('dialog')
  await dialog.locator('#credential-access').click()
  await page.getByRole('option', { name: 'Read and write' }).click()
  await dialog.locator('#credential-client_id').fill('custom')
  await dialog.getByRole('button', { name: 'Use OAuth app' }).click()
  await expect(dialog.getByText('Team Google client', { exact: true })).toBeVisible()
  await expect(dialog.locator('#credential-client_id, #credential-client_secret')).toHaveCount(0)
  await expect(dialog.locator('#credential-access')).toHaveText('Read and write')
  await dialog.getByRole('button', { name: 'Use custom OAuth client' }).click()
  await expect(dialog.locator('#credential-client_id')).toHaveValue('')
})

test('omit plugin services on a fresh tenant and complete inline OAuth', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the Playwright base URL')
  await signIn(page)
  const fixtureOrigin = 'http://127.0.0.1:18382'

  await page.getByRole('button', { name: 'New credential' }).click()
  const dialog = page.getByRole('dialog', { name: 'New credential' })
  await dialog.getByRole('combobox', { name: 'Type' }).click()
  await expect(page.getByRole('option', { name: 'OAuth 2 Authorization Code', exact: true })).toBeVisible()
  await expect(page.getByRole('option', { name: /Telegram Bot|Discord|Webhook URL|Home Assistant|NocoDB|YouTube|Google Calendar|Google Drive|Gmail|Todoist|Capacities|Postiz|GitHub \(OAuth\)/ })).toHaveCount(0)
  await page.getByRole('option', { name: 'OAuth 2 Authorization Code', exact: true }).click()
  await expect(dialog.getByLabel('OAuth callback URL')).toHaveValue('http://127.0.0.1:18380/oauth/callback')
  await dialog.getByLabel('Name').fill('Inline OAuth mock')
  await dialog.getByLabel('Allowed origin').fill(fixtureOrigin)
  await dialog.getByLabel('Client ID').fill('mock-client-id')
  await dialog.getByLabel('Client secret', { exact: true }).fill('mock-client-secret')
  await dialog.getByLabel('Token URL').fill(`${fixtureOrigin}/oauth/token`)
  await dialog.getByLabel('Authorization URL').fill(`${fixtureOrigin}/oauth/authorize`)
  await dialog.getByLabel('Test URL or path (optional)').fill('/auth-check')

  const popupPromise = page.waitForEvent('popup')
  await dialog.getByRole('button', { name: 'Save & Authorize' }).click()
  const popup = await popupPromise
  await popup.waitForLoadState('domcontentloaded').catch(() => {})
  // Once authorized, the dialog transitions to Edit mode and reports Connected.
  const openDialog = page.getByRole('dialog')
  await expect(openDialog.getByText('Connected', { exact: true })).toBeVisible({ timeout: 15_000 })

  // Run Test connection right inside the same dialog against the authorized grant.
  await openDialog.getByRole('button', { name: 'Test connection' }).click()
  await expect(openDialog.getByText('Connection test passed')).toBeVisible({ timeout: 15_000 })
  await openDialog.getByRole('button', { name: 'Done' }).click()
  await expect(openDialog).toBeHidden()
})

test('register a reusable tenant OAuth app and select it for generic OAuth', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the Playwright base URL')
  await signIn(page)
  await page.goto('/admin/settings/oauth-apps')
  await expect(page.getByRole('heading', { name: 'OAuth apps', exact: true })).toBeVisible()
  await expect(page.getByLabel(/OAuth callback URL/)).toHaveValue('http://127.0.0.1:18380/oauth/callback')

  await page.getByRole('button', { name: 'New OAuth app' }).click()
  const appDialog = page.getByRole('dialog', { name: 'New OAuth app' })
  await appDialog.getByLabel('Name').fill('Workspace Google')
  await appDialog.getByLabel('Client ID').fill('mock-google-client-id')
  await appDialog.getByLabel('Client secret', { exact: true }).fill('mock-client-secret')
  await appDialog.getByRole('button', { name: 'Save OAuth app' }).click()
  await expect(appDialog).toBeHidden()
  await expect(page.getByRole('cell', { name: 'Workspace Google', exact: true })).toBeVisible()

  await page.goto('/credentials')
  await page.getByRole('button', { name: 'New credential' }).click()
  const dialog = page.getByRole('dialog', { name: 'New credential' })
  await dialog.getByRole('combobox', { name: 'Type' }).click()
  await page.getByRole('option', { name: 'OAuth 2 Authorization Code', exact: true }).click()
  await dialog.getByRole('button', { name: 'Use OAuth app' }).click()
  await dialog.getByLabel('Allowed origin').fill('https://www.googleapis.com')
  await dialog.getByLabel('Authorization URL').fill('https://accounts.google.com/o/oauth2/v2/auth')
  await dialog.getByLabel('Token URL').fill('https://oauth2.googleapis.com/token')
  await expect(dialog.getByText('Workspace Google')).toBeVisible()
  await expect(dialog.getByLabel('Client ID')).toHaveCount(0)
  await expect(dialog.getByLabel('Client secret', { exact: true })).toHaveCount(0)
  await dialog.getByLabel('Name').fill('Shared OAuth client')
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog).toBeHidden()

  // Verify OAuth app shows 1 linked credential.
  await page.goto('/admin/settings/oauth-apps')
  await expect(page.getByRole('row').filter({ hasText: 'Workspace Google' })).toContainText('1 credential')

  // Verify OAuth connection status badges in Credentials and inside Edit credential.
  await page.goto('/credentials')
  const table = page.getByRole('table')
  const oauthFolder = table.getByRole('button', { name: 'OAuth 2 Authorization Code', exact: true })
  if (await oauthFolder.getAttribute('aria-expanded') !== 'true') await oauthFolder.click()
  const unauthorizedRow = table.getByRole('row').filter({ hasText: 'Shared OAuth client' })
  const authorizedRow = table.getByRole('row').filter({ hasText: 'Inline OAuth mock' })
  await expect(unauthorizedRow).toContainText('Not connected')
  await expect(authorizedRow).toContainText('Connected')

  await unauthorizedRow.getByRole('button', { name: 'Actions for credential Shared OAuth client' }).click()
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
  const editUnauthorized = page.getByRole('dialog', { name: 'Edit credential' })
  await expect(editUnauthorized.getByText('Not connected', { exact: true })).toBeVisible()
  await expect(editUnauthorized.getByRole('button', { name: 'Test connection' })).toBeDisabled()
  await editUnauthorized.getByRole('button', { name: 'Cancel' }).click()

  await authorizedRow.getByRole('button', { name: 'Actions for credential Inline OAuth mock' }).click()
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
  const editAuthorized = page.getByRole('dialog', { name: 'Edit credential' })
  await expect(editAuthorized.getByText('Connected', { exact: true })).toBeVisible()
  await expect(editAuthorized.getByRole('button', { name: 'Test connection' })).toBeEnabled()
  await editAuthorized.getByRole('button', { name: 'Cancel' }).click()
})

test('configure Connect inline without exposing values or approving a cancelled draft', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Missing base URL')
  await signIn(page)
  await page.getByRole('button', { name: 'New credential' }).click()
  const dialog = page.getByRole('dialog', { name: 'New credential' })
  await dialog.getByRole('combobox', { name: 'Type' }).click()
  await page.getByRole('option', { name: 'HTTP Bearer', exact: true }).click()
  await dialog.getByRole('combobox', { name: 'Bearer token source' }).click()
  await page.getByRole('option', { name: 'Secret manager', exact: true }).click()
  await dialog.getByText('Connect a secret manager').click()
  const setup = page.getByRole('dialog', { name: 'Add secret manager' })
  await setup.getByRole('combobox', { name: 'Provider' }).click()
  await page.getByRole('option', { name: '1Password Connect' }).click()
  await setup.getByLabel('Name', { exact: true }).fill('Scoped Connect')
  await setup.getByLabel('Server URL').fill('https://127.0.0.1:19452')
  await setup.getByLabel('Connect access token').fill('fixture-only')
  await expect(setup.getByText('Test connection')).toHaveCount(0)
  await setup.getByLabel('Vault ID').fill('a'.repeat(26))
  await setup.getByLabel('Item ID').fill('b'.repeat(26))
  await setup.getByLabel('Field ID').fill('password')
  await setup.getByRole('button', { name: 'Check known field' }).click()
  await expect(setup.getByRole('status')).toContainText('blocked')
  await setup.getByRole('button', { name: 'Save' }).click()
  await expect(dialog.getByLabel('Vault ID')).toBeVisible()
  await dialog.getByLabel('Item ID').fill('c'.repeat(26))
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(admin)
  const api = createClient(CredentialService, transport)
  const options = { headers: { Authorization: `Bearer ${token}` } }
  const { managers, references } = await api.listSecretManagers({}, options)
  const saved = managers.find(m => m.name === 'Scoped Connect')
  if (!saved) throw new Error('Expected Connect manager')
  expect(saved).toMatchObject({ provider: 'onepassword', mount: '', authMount: '', checkedAt: '' })
  expect(references.some(r => r.managerId === saved.id)).toBe(false)
  await api.deleteSecretManager({ id: saved.id, revision: saved.revision }, options)
})

test('connect a manager inline, preserve the draft and reject a private origin', async ({page, baseURL}) => {
  await signIn(page)
  await page.getByRole('button', {name:'New credential'}).click()
  const dialog = page.getByRole('dialog',{name:'New credential'})
  await dialog.getByLabel('Name').fill('Managed HTTP')
  await dialog.getByRole('combobox',{name:'Type'}).click()
  await page.getByRole('option',{name:'HTTP Bearer',exact:true}).click()
  await dialog.getByLabel('Allowed origin').fill('https://127.0.0.1:19451')
  await dialog.getByLabel('Test URL or path (optional)').fill('/protected')
  await dialog.getByRole('combobox',{name:'Bearer token source'}).click()
  await page.getByRole('option',{name:'Secret manager',exact:true}).click()
  await dialog.getByText('Connect a secret manager').click()
  const setup = page.getByRole('dialog',{name:'Add secret manager'})
  await setup.getByLabel('Server URL').fill('https://127.0.0.1:19452')
  await setup.getByLabel('Token',{exact:true}).fill('fixture-only')
  await setup.getByRole('button',{name:'Test connection'}).click()
  await expect(setup.getByRole('status')).toContainText('blocked')
  const token=process.env.E2E_BAO_TEST_TOKEN
  if(!token){
    await setup.getByRole('button',{name:'Cancel'}).click()
    await expect(dialog.getByLabel('Name')).toHaveValue('Managed HTTP')
    return
  }
  await setup.getByLabel('Server URL').fill('https://127.0.0.1:19451')
  await setup.getByLabel('Token',{exact:true}).fill(token)
  await setup.getByRole('button',{name:'Test connection'}).click()
  await expect(setup.getByRole('status')).toHaveText('Authenticated')
  await setup.getByRole('button',{name:'Save'}).click()
  await dialog.getByLabel('Secret path',{exact:false}).fill('orders/api')
  await dialog.getByLabel('Key',{exact:true}).fill('token')
  await dialog.getByText('Check & use').click()
  await expect(dialog.getByText('Key is readable')).toBeVisible()
  await dialog.getByRole('button',{name:'Test connection'}).click()
  await expect(dialog.getByText('Connection test passed')).toBeVisible()
  await dialog.getByRole('button',{name:'Save credential'}).click()
  await expect(dialog).toBeHidden()
  await page.goto('/admin/settings/secret-managers')
  await expect(page.getByText('Used by Managed HTTP')).toBeVisible()
  await expect(page.getByRole('button',{name:'Remove reference'})).toBeDisabled()

  if (!baseURL) throw new Error('Missing base URL')
  const transport = createTestTransport(baseURL)
  const {token:session} = await createClient(AuthService,transport).login(admin)
  const options = {headers:{Authorization:`Bearer ${session}`}}
  const credentials = createClient(CredentialService,transport)
  const {managers,references} = await credentials.listSecretManagers({},options)
  const manager = managers.find(m=>m.name==='Production')
  const reference = references.find(r=>r.managerId===manager?.id)
  if (!manager || !reference) throw new Error('Expected saved reference')
  const {credential} = await credentials.createCredential({type:'httpBearer',name:'Reused key',fields:{origin:manager.origin},managedFields:{token:{id:reference.id}}},options)
  if (!credential) throw new Error('Expected saved credential')
  const {flow} = await createClient(FlowService,transport).saveFlow({flow:{name:'Managed read',nodes:[
    {id:'start',type:'trigger.start',configJson:'{}'},
    {id:'call',type:'core.http',configJson:JSON.stringify({url:`${manager.origin}/protected`,authMode:'credential',credential:credential.id})},
  ],edges:[{from:'start',to:'call'}]}},options)
  if (!flow) throw new Error('Expected saved flow')
  const runs = createClient(RunService,transport)
  async function run() {
    const {runId}=await runs.startRun({flowId:flow?.id,draft:flow},options)
    await expect.poll(async()=> (await runs.getRun({runId},options)).state?.run?.status).toBe('succeeded')
  }
  await run()
  const roleId=process.env.E2E_BAO_TEST_ROLE
  const secret=process.env.E2E_BAO_TEST_SECRET
  if (roleId && secret) {
    const draft={manager:{...manager,authMount:'team',mount:'orders'},roleId,secret}
    const result=await credentials.checkSecretManager({draft,path:'api',key:'token'},options)
    expect(result.result).toBe('Key is readable')
    await credentials.saveSecretManager(draft,options)
    await credentials.updateCredential({id:credential.id,expectedUpdatedAt:credential.updatedAt,managedFields:{token:{managerId:manager.id,path:'api',key:'token',label:'AppRole'}}},options)
    await run()
  }
})

test('incoming webhook credentials offer secret-manager sources but no deployment alias', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the Playwright base URL')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(admin)
  const options = { headers: { Authorization: `Bearer ${token}` } }
  const credentials = createClient(CredentialService, transport)
  const { manager } = await credentials.saveSecretManager({
    manager: { name: 'Webhook fixture', provider: 'openbao', origin: 'https://vault.example.invalid', mount: 'secret' },
    secret: 'fixture-webhook-token',
  }, options)
  if (!manager) throw new Error('Expected the webhook secret manager')
  const [managed, local] = await Promise.all([
    credentials.createCredential({
      name: 'Managed incoming webhook', type: 'webhookHeader', fields: { header: 'X-Orders-Key' },
      managedFields: { value: { managerId: manager.id, path: 'webhooks/orders', key: 'token', label: 'Orders webhook' } },
    }, options),
    credentials.createCredential({
      name: 'Local incoming webhook', type: 'webhookBearer', fields: { token: 'local-webhook-secret' },
    }, options),
  ])
  if (!managed.credential || !local.credential) throw new Error('Expected saved webhook credentials')
  expect(managed.credential.webhookVerification?.state).not.toBe('local')

  await signIn(page)
  await page.getByRole('searchbox', { name: 'Search credentials by name or type' }).fill('Managed incoming webhook')
  await page.getByRole('button', { name: 'Actions for credential Managed incoming webhook' }).click()
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Edit credential' })
  await expect(dialog.getByRole('status').filter({ hasText: /Verifying secret|Secret unavailable|Secret verified/ })).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Recheck' })).toBeVisible()
  await expect(dialog.getByText('Webhook fixture → Orders webhook')).toBeVisible()
  await dialog.getByRole('combobox', { name: 'Header value source' }).click()
  await expect(page.getByRole('option', { name: 'Stored in Wormation', exact: true })).toBeVisible()
  await expect(page.getByRole('option', { name: 'Secret manager', exact: true })).toBeVisible()
  await expect(page.getByRole('option', { name: 'Deployment alias', exact: true })).toHaveCount(0)
  await page.keyboard.press('Escape')
  await dialog.getByRole('button', { name: 'Cancel' }).click()

  await page.getByRole('searchbox', { name: 'Search credentials by name or type' }).fill('Local incoming webhook')
  await page.getByRole('button', { name: 'Actions for credential Local incoming webhook' }).click()
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click()
  const localDialog = page.getByRole('dialog', { name: 'Edit credential' })
  await localDialog.getByRole('combobox', { name: 'Bearer token source' }).click()
  await expect(page.getByRole('option', { name: 'Stored in Wormation', exact: true })).toBeVisible()
  await expect(page.getByRole('option', { name: 'Secret manager', exact: true })).toBeVisible()
  await expect(page.getByRole('option', { name: 'Deployment alias', exact: true })).toHaveCount(0)
  await page.keyboard.press('Escape')
})
