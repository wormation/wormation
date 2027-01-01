import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { copyFileSync, mkdirSync } from 'node:fs'
import { createClient } from '@connectrpc/connect'
import { enableAutosave } from './flowActions'
import { createTestTransport } from './transport'
import { expect, test, type Page } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

test('concurrent output order edits keep the local order for comparison', async ({ page, context, baseURL }) => {
  if (!baseURL) throw Error('Missing base URL')
  const transport = createTestTransport(baseURL)
  const email = 'smoke@example.test'
  const password = 'browser-smoke-password'
  const { token } = await createClient(AuthService, transport).login({ email, password })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const targets = ['price', 'shipping', 'stock']
  const { flow } = await flows.saveFlow({ flow: {
    name: `Order ${crypto.randomUUID()}`,
    nodes: [{ id: 'start', type: 'trigger.start' },
      ...targets.map((id, i) => ({ id, type: 'core.noop', x: 250, y: i * 180 }))],
    edges: targets.map(to => ({ from: 'start', to })),
  } }, caller)
  if (!flow) throw Error('Missing flow')
  const path = `/flows/${flow.id}`
  await page.goto(path)
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const source = (p: Page) => p.locator('.vue-flow__node[data-id="start"]')
  await source(page).dblclick()
  const peer = await context.newPage()
  await peer.goto(path)
  await source(peer).dblclick()
  await page.getByRole('button', { name: 'Move shipping up' }).click()
  await peer.getByRole('button', { name: 'Move price up' }).click()
  await page.getByRole('button', { name: /^Save draft/ }).click()
  await peer.getByRole('button', { name: 'Compare', exact: true }).click()
  await expect(peer.getByRole('dialog').getByRole('listitem')).toHaveText(['Connection order differs'])
  await peer.getByText('Keep editing', { exact: true }).click()
  await expect(peer.locator('.vue-flow__node[data-id="price"]').getByRole('img', { name: 'Output priority 2 of 3' })).toBeVisible()
  await expect(peer.getByRole('button', { name: 'Move price up' })).toHaveCount(0)
  await expect(peer.getByRole('button', { name: /^Save draft/ })).toBeDisabled()
  const saved = (await flows.getFlow({ id: flow.id }, caller)).flow
  expect(saved?.edges.map(e => e.to)).toEqual(['price', 'stock', 'shipping'])
})

test('shared drafts through nginx across replicas', async ({ browser, baseURL }) => {
  test.skip(process.env.E2E_COLLABORATION !== '1', 'Run with E2E_COLLABORATION=1')
  test.setTimeout(90000)
  const { E2E_RUNTIME, E2E_SERVER, E2E_DATABASE_URL } = process.env
  if (!baseURL || !E2E_RUNTIME || !E2E_SERVER || !E2E_DATABASE_URL) throw new Error('Missing fixture')
  const password = 'browser-smoke-password'
  const email = 'smoke@example.test'
  execFileSync(E2E_SERVER, ['user', 'create', '--email', 'peer@example.test', '--name', 'Sarah'], {
    cwd: E2E_RUNTIME, env: { DATABASE_URL: E2E_DATABASE_URL, WORMATION_USER_PASSWORD: password },
  })
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login({ email, password })
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const { flow } = await flows.createFlow({ name: 'Shared' }, caller)
  if (!flow) throw new Error('Expected flow')
  const docker = (...args: string[]) => execFileSync('docker', args, { encoding: 'utf8' }).trim()
  const containers: string[] = []
  async function open(page: Page, port: number, user: string) {
    const nginx = docker('create', '-p', '127.0.0.1::80', '-e', `WORMATION_API_UPSTREAM=host.docker.internal:${port}`, 'nginx:1-alpine')
    containers.push(nginx)
    mkdirSync(`${E2E_RUNTIME}/templates`, { recursive: true })
    copyFileSync('../docker/nginx.conf', `${E2E_RUNTIME}/templates/default.conf.template`)
    docker('cp', `${E2E_RUNTIME}/templates`, `${nginx}:/etc/nginx/`)
    docker('cp', `${E2E_RUNTIME}/ui/.`, `${nginx}:/usr/share/nginx/html/`)
    docker('start', nginx)
    const url = `http://${docker('port', nginx, '80/tcp')}`
    await expect.poll(async () => page.request.get(url).then(r => r.status()).catch(() => 0)).toBe(200)
    await page.goto(url)
    await page.getByLabel('Email', { exact: true }).fill(user)
    await page.getByLabel('Password', { exact: true }).fill(password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.waitForURL(`${url}/flows`)
    await expect(page.getByRole('button', { name: 'New flow', exact: true })).toBeVisible()
    await page.goto(`${url}/flows/${flow?.id}`)
    await expect(page.getByLabel('Flow name', { exact: true })).toHaveValue('Shared')
  }
  const a = await browser.newPage()
  const b = await browser.newPage()
  const replica = () => spawn(E2E_SERVER, ['serve'], {
    cwd: E2E_RUNTIME, stdio: 'inherit',
    env: { DATABASE_URL: E2E_DATABASE_URL, WORMATION_LISTEN: '127.0.0.1:18384',
      WORMATION_UPDATE_CHECK_URL: 'http://127.0.0.1:18382/CHANGELOG.md',
      WORMATION_UPDATE_RELEASES_URL: 'http://127.0.0.1:18382/releases',
      WORMATION_OIDC_KEY_FILE: `${E2E_RUNTIME}/oidc.key` },
  })
  let server = replica()
  const name = (p: Page) => p.getByLabel('Flow name', { exact: true })
  try {
    await open(a, 18380, email)
    await open(b, 18384, 'peer@example.test')
    await expect(a.getByText('Sarah', { exact: true })).toBeVisible()
    await enableAutosave(a)
    await name(a).fill('Shared automatically')
    await expect(name(b)).toHaveValue('Shared automatically', { timeout: 10000 })
    const history = await versions.listVersions({ flowId: flow.id }, caller)
    expect(history.versions[0]?.message).toBe('Autosave')
    const saved = (await flows.getFlow({ id: flow.id }, caller)).flow
    expect(saved?.publishedVersion).toBe(flow.publishedVersion)
    expect(saved?.enabled).toBe(flow.enabled)
    expect(saved?.draftVersion).toBe(flow.draftVersion + 1n)
    await name(b).fill('Keep me')
    await name(a).fill('Winner')
    await a.getByRole('button', { name: 'Save draft' }).click()
    await b.getByRole('button', { name: 'Compare', exact: true }).click()
    await expect(b.getByText('Flow name differs')).toBeVisible()
    await b.getByText('Keep editing', { exact: true }).click()
    await expect(name(b)).toHaveValue('Keep me')
    await expect(b.getByRole('button', { name: 'Save draft' })).toBeDisabled()
    await b.getByText('Reload latest', { exact: true }).click()
    await b.getByText('Discard and reload', { exact: true }).click()
    await expect(name(b)).toHaveValue('Winner')
    const version = flow.draftVersion + 2n
    await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: version, expectedPublishedVersion: flow.publishedVersion }, caller)
    await expect(b.getByTitle(`Triggers use version ${version}`)).toBeVisible()
    await versions.setFlowActive({ flowId: flow.id, expectedPublishedVersion: version, enabled: false }, caller)
    await expect(b.getByTitle(`Triggers use version ${version}`).getByRole('switch')).not.toBeChecked()
    await versions.restoreVersion({ flowId: flow.id, version: flow.draftVersion, expectedDraftVersion: version }, caller)
    await expect(name(a)).toHaveValue('Shared')
    await expect(name(b)).toHaveValue('Shared')
    const exited = once(server, 'exit')
    server.kill('SIGKILL')
    await exited
    await expect(b.getByText(/Disconnected · retrying/)).toBeVisible()
    await a.route('**/wormation.v1.FlowService/SaveFlow', async route => {
      await route.fetch()
      await route.abort('failed')
    }, { times: 1 })
    await name(a).fill('Lost acknowledgement')
    await a.getByRole('button', { name: 'Save draft' }).click()
    await expect(a.getByRole('status').filter({ hasText: /^Saved$/ })).toBeVisible()
    server = replica()
    await expect(name(b)).toHaveValue('Lost acknowledgement', { timeout: 15000 })
    expect((await flows.getFlow({ id: flow.id }, caller)).flow?.draftVersion).toBe(version + 2n)
    await name(a).fill('First contender')
    await name(b).fill('Second contender')
    await Promise.all([a, b].map(page => page.keyboard.press('Control+s')))
    await expect.poll(async () => (await flows.getFlow({ id: flow.id }, caller)).flow?.draftVersion).toBe(version + 3n)
    const winner = (await flows.getFlow({ id: flow.id }, caller)).flow?.name
    const loser = winner === 'First contender' ? b : a
    await expect(loser.getByText('Compare', { exact: true })).toBeVisible()
    await expect(name(a)).toHaveValue('First contender')
    await expect(name(b)).toHaveValue('Second contender')
    await b.close()
    // The crashed replica could not release its original 45-second lease.
    await expect(a.getByText('Sarah', { exact: true })).toHaveCount(0, { timeout: 65000 })
  } finally {
    server.kill()
    await a.close()
    await b.close()
    for (const id of containers) docker('rm', '-fv', id)
  }
})
