import { createSocket } from 'node:dgram'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:https'
import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

test('save, reopen and run approved Network Diagnostics v1 checks', async ({ page, baseURL }) => {
  test.skip(process.env.E2E_NETWORK !== '1' || process.env.E2E_VERSIONED !== '1')
  if (!baseURL) throw new Error('Missing fixture URL')
  const dir = process.env.E2E_RUNTIME
  const https = createServer({ cert: await readFile(`${dir}/network.crt`), key: await readFile(`${dir}/network.key`) }, (req, res) => {
    if (req.url !== '/domain/example.test') return res.writeHead(404).end()
    res.end('{"objectClassName":"domain","ldhName":"example.test","status":["active"]}')
  })
  const dns = createSocket('udp4')
  dns.on('message', (query, peer) => {
    // The saved draft must request AAAA (28), not the imported A record.
    expect(query.readUInt16BE(query.length - 4)).toBe(28)
    query.writeUInt16BE(0x8180, 2)
    query.writeUInt16BE(1, 6)
    const loopback = Buffer.alloc(16)
    loopback[15] = 1
    dns.send(Buffer.concat([query, Buffer.from('c00c001c00010000003c0010', 'hex'), loopback]), peer.port, peer.address)
  })
  dns.bind(18474, '127.0.0.1')
  await once(dns, 'listening')
  https.listen(18475, '::')
  await once(https, 'listening')
  try {
    const transport = createTestTransport(baseURL)
    const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
    const { token } = await createClient(AuthService, transport).login(account)
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const runs = createClient(RunService, transport)
    const flows = createClient(FlowService, transport)
    const bundleJson = await readFile('../examples/node-smoke-tests/57-network-health.json', 'utf8')
    const { flowIds: [flowId] } = await createClient(VersionService, transport).importBundle({ bundleJson }, caller)
    await page.goto(`/flows/${flowId}`)
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const checks = ['dns', 'ping', 'tls', 'tcp', 'rdap']
    const open = async (id: string) => {
      await page.locator('.rm-node').filter({ hasText: `Check ${id}` }).locator('.node-tile').dblclick()
      await expect(page.locator(`#${id}-operation`)).toBeVisible()
      await expect(page.locator(`#${id}-recordType`)).toHaveCount(id === 'dns' ? 1 : 0)
      await expect(page.locator(`#${id}-warningDays`)).toHaveCount(id === 'tls' ? 1 : 0)
    }
    for (const id of checks) {
      await open(id)
      await page.locator(`#${id}-timeout`).fill('3')
      if (id === 'dns') {
        await page.locator('#dns-recordType').click()
        await page.getByRole('option', { name: 'AAAA', exact: true }).click()
      }
      if (id === 'tls') await page.locator('#tls-warningDays').fill('0')
    }
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    await page.reload()
    const { flow } = await flows.getFlow({ id: flowId }, caller)
    for (const id of checks) {
      const node = flow?.nodes.find(n => n.id === id)
      if (!node) throw new Error(`Missing saved node ${id}`)
      expect(node.behaviorVersion).toBe(1)
      const config: unknown = JSON.parse(node.configJson)
      expect(config).toMatchObject({ operation: id, timeout: 3 })
      await open(id)
      await expect(page.locator(`#${id}-timeout`)).toHaveValue('3')
      if (id === 'dns') {
        expect(config).toMatchObject({ recordType: 'AAAA' })
        await expect(page.locator('#dns-recordType')).toHaveText('AAAA')
      }
      if (id === 'tls') {
        expect(config).toMatchObject({ warningDays: 0 })
        await expect(page.locator('#tls-warningDays')).toHaveValue('0')
      }
    }
    await page.getByRole('button', { name: 'Execute', exact: true }).click()
    const latest = async () => (await runs.listRuns({ flowId }, caller)).runs[0]
    await expect.poll(async () => (await latest())?.status, { timeout: 15000 }).toBe('succeeded')
    const runId = (await latest())?.id
    for (const id of checks) {
      const { itemsJson } = await runs.getNodeData({ runId, nodeId: id, side: DataSide.OUTPUT }, caller)
      const items: unknown = JSON.parse(itemsJson)
      // Some hosts silently drop even local ICMP echo. A missing reply is data.
      if (id === 'ping' && itemsJson.includes('"timeout"')) {
        expect(items).toMatchObject([{ network: { operation: id, status: 'timeout', ok: false, details: { reachable: false } } }])
      } else {
        expect(items).toMatchObject([{ network: { operation: id, status: 'success', ok: true } }])
      }
      if (id === 'dns') expect(items).toMatchObject([{ network: { details: { recordType: 'AAAA', records: [{ value: '::1' }] } } }])
      if (id === 'tls') expect(items).toMatchObject([{ network: { details: { expiresSoon: false } } }])
    }
  } finally {
    dns.close()
    https.close()
  }
})
