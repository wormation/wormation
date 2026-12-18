import { sign } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

test('create a masked Discord Webhook credential in an imported legacy flow and round-trip it', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED === '0', 'The smoke bundle pins behavior v1')
  if (!baseURL) throw new Error('Missing base URL')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const versions = createClient(VersionService, transport)
  const bundleJson = await readFile('../examples/node-smoke-tests/58-discord-webhook.json', 'utf8')
  const { flowIds } = await versions.importBundle({ bundleJson }, caller)
  expect(flowIds).toHaveLength(1)
  await page.goto(`/flows/${flowIds[0]}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  // New nodes come from the Marketplace. The imported v1 node keeps its native credential preset.
  const palette = page.getByRole('complementary', { name: 'Nodes' })
  await palette.getByRole('textbox', { name: 'Search nodes' }).fill('Discord Webhook')
  await expect(palette).toContainText('Install and enable wormation/plugin-discord in Marketplace to add Discord Webhook.')
  await page.locator('.rm-node').filter({ hasText: 'Discord Webhook' }).locator('.node-tile').dblclick()
  await expect(page.getByText('Message', { exact: true }).first()).toBeVisible()
  await expect(page.getByText('Channel ID', { exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Create credential' }).click()
  const dialog = page.getByRole('dialog', { name: 'New credential' })
  await expect(dialog.getByText(/Integrations → Webhooks/)).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Test connection' })).toHaveCount(0)
  const url = dialog.getByLabel('Webhook URL', { exact: true })
  await expect(url).toHaveAttribute('type', 'password')
  const name = 'Node Smoke Tests · Discord Webhook'
  await dialog.getByLabel('Name', { exact: true }).fill(name)
  const other = 'https://other.example.test/hook'
  await url.fill(other)
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog.getByText(/Enter a Discord channel webhook URL/)).toBeVisible()
  const secret = 'https://discord.com/api/webhooks/123/sentinel-private-token'
  await url.fill(secret)
  await dialog.getByRole('button', { name: 'Save credential' }).click()
  await expect(dialog).toBeHidden()
  await expect(page.getByTitle(`Edit credential: ${name}`)).toBeVisible()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  const api = createClient(CredentialService, transport)
  const { credentials } = await api.listCredentials({}, caller)
  const saved = credentials.find(c => c.name === name)
  if (!saved) throw new Error('Missing inline credential')
  expect(saved.type).toBe('webhookUrl')
  expect(saved.publicMeta).toEqual({ presetId: 'discord-webhook' })
  await expect(api.updateCredential({ id: saved.id, fields: { url: other } }, caller)).rejects.toThrow(/Discord channel webhook URL/)
  const exported = await versions.exportBundle({ flowIds }, caller)
  expect(exported.bundleJson).toContain(name)
  expect(exported.bundleJson).not.toContain('sentinel-private-token')
  await api.updateCredential({ id: saved.id, fields: { url: 'https://discord.com/api/v10/webhooks/456/replacement-token' } }, caller)
  expect((await versions.exportBundle({ flowIds }, caller)).bundleJson).toBe(exported.bundleJson)
  const { credential } = await api.createCredential({ name: 'Generic webhook', type: 'webhookUrl', fields: { url: other } }, caller)
  if (!credential) throw new Error('Missing generic credential')
  await api.updateCredential({ id: credential.id, fields: { url: secret } }, caller)
})

test('legacy HTTP and Discord approval smoke bundles still run', async ({ baseURL }) => {
  test.skip(process.env.E2E_VERSIONED !== '1')
  const { E2E_RUNTIME, E2E_SERVER, E2E_DATABASE_URL } = process.env
  if (!baseURL || !E2E_RUNTIME || !E2E_SERVER || !E2E_DATABASE_URL) throw new Error('Missing fixture')
  const cli = (...args: string[]) => execFileSync(E2E_SERVER, args, { cwd: E2E_RUNTIME,
    env: { DATABASE_URL: E2E_DATABASE_URL, WORMATION_USER_PASSWORD: 'reviewer-test-password', WORMATION_DISCORD_APPLICATION_ID: '111' } })
  cli('user', 'create', '--email', 'reviewer@example.test')
  cli('discord-approval', '--tenant', 'default', 'link', '--email', 'reviewer@example.test', '--discord-user-id', '222')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const runs = createClient(RunService, transport)
  const credentials = createClient(CredentialService, transport)
  for (const type of ['telegramBot', 'httpBearer']) {
    await credentials.createCredential({ name: `Node Smoke Tests · ${type} fixture`, type, fields: {
      origin: 'http://127.0.0.1:18471', token: 'fixture-only',
    } }, caller)
  }
  await credentials.createCredential({ name: 'Node Smoke Tests · Discord approval fixture', type: 'httpHeader',
    fields: { origin: 'http://127.0.0.1:18473', header: 'Authorization', value: 'Bot fixture' } }, caller)
  for (const file of ['18-http-integrations-loopback-mocks', '40-discord-approval']) {
    const approval = file.startsWith('40')
    let button = ''
    const mock = createServer(async (req, res) => {
      let body = ''
      req.setEncoding('utf8')
      for await (const chunk of req) body += String(chunk)
      if (approval) button = body.match(/wa1:[a-f0-9]+:[a-f0-9]+:a/)?.[0] ?? ''
      res.setHeader('content-type', 'application/json')
      res.end('{"ok":true,"id":"555"}')
    })
    mock.listen(approval ? 18473 : 18471, '127.0.0.1')
    await once(mock, 'listening')
    try {
      const bundleJson = await readFile(`../examples/node-smoke-tests/${file}.json`, 'utf8')
      const { flowIds: [flowId] } = await createClient(VersionService, transport).importBundle({ bundleJson }, caller)
      const { runId } = await runs.startRun({ flowId, inputJson: '{}' }, caller)
      const status = async () => (await runs.listRuns({ flowId }, caller)).runs.find(r => r.id === runId)?.status
      if (approval) {
        await expect.poll(status).toBe('waiting')
        const key = await readFile(`${E2E_RUNTIME}/discord.pem`)
        const body = JSON.stringify({ type: 3, application_id: '111', user: { id: '222' }, data: { component_type: 2, custom_id: button } })
        const timestamp = String(Math.floor(Date.now() / 1000))
        const signature = sign(null, Buffer.from(timestamp + body), key).toString('hex')
        const reply = await fetch('http://127.0.0.1:18380/discord/interactions', { method: 'POST', body,
          headers: { 'X-Signature-Ed25519': signature, 'X-Signature-Timestamp': timestamp } })
        expect(await reply.text()).toContain('Approval recorded')
      }
      await expect.poll(status).toBe('succeeded')
    } finally {
      mock.close()
    }
  }
})

test('Discord v2 project assigns a role only on Yes', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_VERSIONED !== '1')
  if (!baseURL) throw new Error('Missing fixture URL')
  const key = await readFile(`${process.env.E2E_RUNTIME}/discord.pem`)
  const prompts: string[] = []
  let roles = 0
  const channel = '999999999999999999'
  const mock = createServer(async (req, res) => {
    if (req.headers.authorization !== 'Bot fixture') return res.writeHead(401).end()
    let body = ''
    req.setEncoding('utf8')
    for await (const chunk of req) body += String(chunk)
    if (req.url === '/api/v10/guilds/111/channels') return res.end(JSON.stringify({ id: channel }))
    if (req.url === `/api/v10/channels/${channel}/messages`) {
      prompts.push(body)
      return res.end(JSON.stringify({ id: '555', channel_id: channel, content: 'Review request' }))
    }
    if (req.url === '/api/v10/guilds/111/members/222/roles/333' && req.method === 'PUT') {
      roles++
      return res.writeHead(204).end()
    }
    res.writeHead(404).end()
  })
  mock.listen(18473, '127.0.0.1')
  await once(mock, 'listening')
  try {
    const transport = createTestTransport(baseURL)
    const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
    const { token } = await createClient(AuthService, transport).login(account)
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const runs = createClient(RunService, transport)
    await createClient(CredentialService, transport).createCredential({
      name: 'Node Smoke Tests · Discord response fixture', type: 'httpHeader',
      fields: { origin: 'http://127.0.0.1:18473', header: 'Authorization', value: 'Bot fixture' },
    }, caller)
    const bundleJson = await readFile('../examples/node-smoke-tests/56-discord-project.json', 'utf8')
    const { flowIds: [flowId] } = await createClient(VersionService, transport).importBundle({ bundleJson }, caller)
    await page.goto(`/flows/${flowId}`)
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const tile = page.locator('.rm-node').filter({ hasText: 'Ask member' }).locator('.node-tile')
    await tile.dblclick()
    await expect(page.locator('#ask-operation')).toContainText('Send and Wait')
    await expect(page.locator('#ask-responderId')).toBeVisible()
    await expect(page.locator('#ask-roleId')).toHaveCount(0)
    const choose = async (field: string, label: string) => {
      await page.locator(`#ask-${field}`).click()
      await page.getByRole('option', { name: label, exact: true }).click()
    }
    for (const [resource, field, operations] of [
      ['Message', 'operation', ['Send', 'Delete', 'Get', 'Get Many', 'React with Emoji']],
      ['Channel', 'channelOperation', ['Create', 'Delete', 'Get', 'Get Many', 'Update']],
      ['Member', 'memberOperation', ['Ban', 'Kick', 'Get Many', 'Role Add', 'Role Remove', 'Timeout', 'Unban']],
    ] as const) {
      if (resource !== 'Message') await choose('resource', resource)
      for (const op of operations) {
        await choose(field, op)
        const shown = async (key: string, visible: boolean) => {
          await expect(page.locator(`#ask-${key}`)).toHaveCount(visible ? 1 : 0)
        }
        await shown('roleId', op.startsWith('Role'))
        await shown('userId', resource === 'Member' && op !== 'Get Many')
        await shown('serverId', resource === 'Member' || (resource === 'Channel' && ['Create', 'Get Many'].includes(op)))
        await shown('channelId', resource === 'Message' || (resource === 'Channel' && !['Create', 'Get Many'].includes(op)))
        await shown('emoji', op === 'React with Emoji')
        await shown('messageId', resource === 'Message' && ['Delete', 'Get', 'React with Emoji'].includes(op))
      }
    }
    page.once('dialog', dialog => dialog.accept())
    await page.reload()
    await tile.dblclick()
    await expect(page.locator('#ask-mode')).toContainText('Choice')
    for (const action of ['no', 'yes']) {
      const { runId } = await runs.startRun({ flowId, inputJson: '{}' }, caller)
      const status = async () => (await runs.listRuns({ flowId }, caller)).runs.find(r => r.id === runId)?.status
      await expect.poll(status).toBe('waiting')
      const custom = prompts.at(-1)?.match(new RegExp(`wr1:[a-f0-9]+:[a-f0-9]+:${action}`))?.[0]
      expect(custom).toBeTruthy()
      const body = JSON.stringify({ type: 3, application_id: '111', channel_id: channel, message: { id: '555' },
        user: { id: '222' }, data: { component_type: 2, custom_id: custom } })
      const timestamp = String(Math.floor(Date.now() / 1000))
      const signature = sign(null, Buffer.from(timestamp + body), key).toString('hex')
      const reply = await fetch('http://127.0.0.1:18380/discord/interactions', { method: 'POST', body,
        headers: { 'X-Signature-Ed25519': signature, 'X-Signature-Timestamp': timestamp } })
      expect(await reply.text()).toContain('Response recorded')
      await expect.poll(status).toBe('succeeded')
      expect(roles).toBe(action === 'yes' ? 1 : 0)
    }
    expect(prompts).toHaveLength(2)
  } finally {
    mock.close()
  }
})
