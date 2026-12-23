import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:tls'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

const port = 18476
const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
// Reuses the short-lived certificate that the network fixture makes the worker trust.
test.skip(process.env.E2E_NETWORK !== '1' || process.env.E2E_VERSIONED !== '1')

async function sink() {
  const dir = process.env.E2E_RUNTIME
  const mails: { to: string[]; raw: string }[] = []
  const server = createServer({
    cert: await readFile(`${dir}/network.crt`), key: await readFile(`${dir}/network.key`),
  }, socket => {
    let buffer = ''
    let data = false
    let mail = { to: [] as string[], raw: '' }
    socket.on('error', () => {})
    socket.write('220 sink\r\n')
    socket.on('data', chunk => {
      buffer += chunk.toString('latin1')
      for (let end = buffer.indexOf('\r\n'); end >= 0; end = buffer.indexOf('\r\n')) {
        const line = buffer.slice(0, end)
        buffer = buffer.slice(end + 2)
        if (data && line !== '.') { mail.raw += `${line.replace(/^\./, '')}\r\n`; continue }
        if (data) {
          data = false
          mails.push(mail)
          mail = { to: [], raw: '' }
          socket.write('250 stored\r\n')
        } else if (line.startsWith('EHLO')) socket.write('250-sink\r\n250 AUTH PLAIN\r\n')
        else if (line.startsWith('AUTH')) socket.write('235 ok\r\n')
        else if (line === 'DATA') { data = true; socket.write('354 go\r\n') }
        else {
          if (line.startsWith('RCPT')) mail.to.push(line)
          socket.write('250 ok\r\n')
        }
      }
    })
  })
  server.listen(port, '127.0.0.1')
  await once(server, 'listening')
  return { mails, close: () => server.close() }
}

async function setup(baseURL: string | undefined) {
  if (!baseURL) throw Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const credentials = createClient(CredentialService, transport)
  const name = 'Node Smoke Tests · smtp fixture'
  // Imported flows keep using the credential, so both tests share it and the sink port.
  const existing = (await credentials.listCredentials({}, caller)).credentials.find(c => c.name === name)
  const credential = existing ?? (await credentials.createCredential({ name, type: 'smtp', fields: {
    host: 'localhost', port: String(port), username: 'fixture', password: 'fixture', tls: 'implicit',
  } }, caller)).credential
  if (!credential) throw Error('Missing credential')
  return { transport, caller, credential: credential.id, flows: createClient(FlowService, transport), runs: createClient(RunService, transport) }
}

async function login(page: Page, id: string) {
  await page.goto(`/flows/${id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
}

test('the HTML email example reaches a TLS server', async ({ baseURL }) => {
  const smtp = await sink()
  try {
    const { transport, caller, runs } = await setup(baseURL)
    const bundleJson = await readFile('../examples/node-smoke-tests/65-html-email.json', 'utf8')
    const { flowIds: [flowId] } = await createClient(VersionService, transport).importBundle({ bundleJson }, caller)
    const { runId } = await runs.startRun({ flowId, inputJson: '{}' }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 20000 }).toBe('succeeded')
    const { itemsJson } = await runs.getNodeData({ runId, nodeId: 'smtp', side: DataSide.OUTPUT }, caller)
    expect(JSON.parse(itemsJson)).toEqual([{ code: 250, messageId: expect.stringMatching(/^<.+@example\.invalid>$/) }])
    expect(smtp.mails).toHaveLength(1)
    const raw = smtp.mails[0]?.raw ?? ''
    expect(raw).toContain('multipart/mixed')
    expect(raw).toContain('multipart/alternative')
    expect(raw).toContain('<strong>Wormation</strong>')
    expect(raw).toContain('filename="news.txt"')
    expect(raw).toContain(Buffer.from('Hello from Wormation\n').toString('base64'))
  } finally {
    smtp.close()
  }
})

test('upgrade Send Email, compose HTML and keep hidden values', async ({ page, baseURL }) => {
  const smtp = await sink()
  try {
    const { caller, credential, flows, runs } = await setup(baseURL)
    const { flow } = await flows.saveFlow({ flow: { name: 'Compose HTML email', nodes: [
      { id: 'start', type: 'trigger.start' },
      { id: 'mail', type: 'integration.smtp', behaviorVersion: 1, x: 260, configJson: JSON.stringify({
        credential, from: 'shop@example.invalid', to: 'zoe@example.invalid', subject: 'Hi', text: 'Plain {{ $json.name }}',
      }) },
    ], edges: [{ from: 'start', to: 'mail' }] } }, caller)
    if (!flow) throw Error('Missing flow')
    const run = async () => {
      const { runId } = await runs.startRun({ flowId: flow.id, inputJson: '{"name":"<b>Zoe</b>"}' }, caller)
      await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status, { timeout: 20000 }).toBe('succeeded')
      return smtp.mails.at(-1)
    }
    expect((await run())?.raw).not.toContain('Content-Type')

    await login(page, flow.id)
    await page.locator('.rm-node').filter({ hasText: 'Send Email' }).locator('.node-tile').dblclick()
    await page.getByText('Preview upgrade to v2').click()
    await expect(page.getByText(/Keep sending plain text/)).toBeVisible()
    await page.getByRole('button', { name: 'Upgrade draft' }).click()
    const format = page.locator('#mail-format')
    await expect(format).toHaveText('Plain text')
    const field = (name: string) => page.locator(`.cm-content[aria-label="${name}"], [aria-label="${name}"] .cm-content`)
    await expect(field('Message')).toContainText('Plain {{ $json.name }}')
    await expect(page.locator('#mail-html')).toHaveCount(0)
    const choose = async (name: string) => {
      await format.click()
      await page.getByRole('option', { name, exact: true }).click()
    }
    await choose('HTML and plain text')
    await expect(page.getByText(/Sent as written/)).toBeVisible()
    await page.getByRole('group', { name: 'HTML message value mode', exact: true })
      .getByRole('button', { name: 'Expression', exact: true }).click()
    await field('HTML message').fill('<p>Hi {{ escapeHtml($json.name) }}</p>')
    await page.locator('#mail-bcc').fill('archive@example.invalid')
    await choose('HTML')
    await expect(field('Message')).toHaveCount(0)
    await page.getByRole('button', { name: 'Undo', exact: true }).click()
    await expect(format).toHaveText('HTML and plain text')
    await expect(field('Message')).toContainText('Plain {{ $json.name }}')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    const saved = (await flows.getFlow({ id: flow.id }, caller)).flow?.nodes.find(n => n.id === 'mail')
    expect(saved?.behaviorVersion).toBe(2)
    expect(JSON.parse(saved?.configJson ?? '{}')).toMatchObject({
      format: 'both', text: 'Plain {{ $json.name }}', html: '<p>Hi {{ escapeHtml($json.name) }}</p>', bcc: 'archive@example.invalid',
    })
    await page.reload()
    await page.locator('.rm-node').filter({ hasText: 'Send Email' }).locator('.node-tile').dblclick()
    await expect(format).toHaveText('HTML and plain text')
    await page.screenshot({ path: `${process.env.E2E_SHOT ?? '../target/browser-smoke'}/send-email.png` })
    const mail = await run()
    expect(mail?.to).toHaveLength(2)
    expect(mail?.raw).not.toContain('archive@')
    expect(mail?.raw).toContain('<p>Hi &lt;b&gt;Zoe&lt;/b&gt;</p>')
    expect(mail?.raw).toContain('Plain <b>Zoe</b>')
  } finally {
    smtp.close()
  }
})

test('MCP creates the same email and rejects an unknown format', async ({ request, baseURL }) => {
  const { transport, caller, credential, flows } = await setup(baseURL)
  const { token } = await createClient(AuthService, transport).issueApiToken({
    name: 'Email MCP', scopes: ['flows:read', 'flows:write', 'credentials:read'],
  }, caller)
  const create = async (format: string) => {
    const response = await request.post('/mcp', {
      headers: { Authorization: `Bearer ${token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
      data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'create_flow', arguments: {
        name: `MCP email ${format}`, operations: [
          { op: 'add_node', type: 'integration.smtp', id: 'mail', config: {
            credential, format, from: 'shop@example.invalid', to: 'zoe@example.invalid', subject: 'Hi', html: '<p>Hi</p>', text: 'Hi',
          } },
          { op: 'connect', from: 'start', to: 'mail' },
        ],
      } } },
    })
    return response.text()
  }
  expect(await create('mjml')).toContain('choose text, html or both')
  const created = await create('both')
  expect(created, created).not.toContain('"isError":true')
  const flow = (await flows.listFlows({}, caller)).flows.find(f => f.name === 'MCP email both')
  const saved = (await flows.getFlow({ id: flow?.id }, caller)).flow?.nodes.find(n => n.id === 'mail')
  expect(saved?.behaviorVersion).toBe(2)
  expect(JSON.parse(saved?.configJson ?? '{}')).toMatchObject({ format: 'both', html: '<p>Hi</p>' })
})
