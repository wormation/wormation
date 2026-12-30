import { once } from 'node:events'
import { createECDH, randomBytes } from 'node:crypto'
import { createServer } from 'node:net'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

test.skip(process.env.E2E_NOTIFICATIONS !== '1')

test('a push event reaches the service worker with the application tab closed', async ({ context, page, baseURL }) => {
  if (!baseURL) throw Error('Missing test URL')
  await context.grantPermissions(['notifications'], { origin: baseURL })
  // Keep the DevTools connection on a blank tab. Chromium supplies the push
  // event locally so no browser service or external account is needed.
  const blank = await context.newPage()
  const cdp = await context.newCDPSession(blank)
  let registrationId = ''
  cdp.on('ServiceWorker.workerRegistrationUpdated', ({ registrations }) => {
    for (const r of registrations) if (!r.isDeleted && r.scopeURL === `${baseURL}/`) registrationId = r.registrationId
  })
  await cdp.send('ServiceWorker.enable')
  await page.goto('/login')
  await page.evaluate(async () => {
    await navigator.serviceWorker.register('/approval-push.js')
    const { active } = await navigator.serviceWorker.ready
    if (!active) throw Error('Service worker is not active')
    // `ready` can resolve while the worker is still activating.
    await new Promise<void>(resolve => {
      const check = () => { if (active.state === 'activated') resolve() }
      active.addEventListener('statechange', check)
      check()
    })
  })
  await expect.poll(() => registrationId).not.toBe('')
  await page.close()
  const worker = context.serviceWorkers().find(w => w.url().endsWith('/approval-push.js'))
  if (!worker) throw Error('Service worker missing')
  const run = crypto.randomUUID()
  const approval = crypto.randomUUID()
  await cdp.send('ServiceWorker.deliverPushMessage', { origin: baseURL, registrationId, data: JSON.stringify({ run, approval }) })
  const notifications = () => worker.evaluate(async () => {
    if (!('registration' in self) || !(self.registration instanceof ServiceWorkerRegistration)) throw Error('Service worker registration missing')
    return (await self.registration.getNotifications()).map(n => [n.title, n.body, n.tag])
  })
  // Allow for a cold browser on slow CI runners.
  await expect.poll(notifications, { timeout: 15_000 }).toEqual([['Wormation', 'An approval needs your review.', `/approvals?run=${run}&request=${approval}`]])
  await cdp.send('ServiceWorker.deliverPushMessage', { origin: baseURL, registrationId, data: '{"test":true}' })
  await expect.poll(notifications).toContainEqual(['Wormation', 'Test notification received.', '/profile#notifications'])
  await cdp.send('ServiceWorker.deliverPushMessage', { origin: baseURL, registrationId, data: '{"run":"//external.example","reminder":true}' })
  await expect.poll(notifications).toContainEqual(['Wormation', 'An approval deadline is approaching.', '/approvals'])
})

test('push consent uses the current browser and sign-out revokes its binding', async ({ context, page, baseURL }) => {
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const runs = createClient(RunService, transport)
  await context.grantPermissions(['notifications'], { origin: baseURL })
  // Substitute the browser provider only. Exercise a real registration,
  // the server's validation and the cookie session without sending a push.
  await page.addInitScript(keys => {
    let active = false
    const subscription = {
      endpoint: 'https://updates.push.services.mozilla.com/wpush/v2/fixture', keys,
      unsubscribe: async () => { active = false; return true },
    }
    Object.defineProperties(PushManager.prototype, {
      subscribe: { value: async (options: PushSubscriptionOptionsInit) => {
        if (!options.userVisibleOnly || !options.applicationServerKey) throw Error('Expected VAPID')
        active = true
        return subscription
      } },
      getSubscription: { value: async () => active ? subscription : null },
    })
  }, { p256dh: createECDH('prime256v1').generateKeys().toString('base64url'), auth: randomBytes(16).toString('base64url') })
  await page.goto('/profile#notifications')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const toggle = page.getByRole('switch', { name: 'Push notifications on this device' })
  await expect(toggle).not.toBeChecked()
  await toggle.click()
  await expect(toggle).toBeChecked()
  await expect(page.getByRole('button', { name: 'Send test notification' })).toBeVisible()
  await toggle.click()
  await expect(toggle).not.toBeChecked()
  await toggle.click()
  await expect(toggle).toBeChecked()
  const deviceId = await page.evaluate(() => localStorage.getItem('wormation.approvalPush'))
  if (!deviceId) throw Error('Missing device ID')
  const prefs = () => runs.getNotificationPreferences({ deviceId }, caller)
  expect((await prefs()).pushEnabled).toBe(true)
  expect((await runs.getNotificationPreferences({ deviceId: crypto.randomUUID() }, caller)).pushEnabled).toBe(false)
  await page.getByRole('button', { name: /account menu/i }).click()
  await page.getByRole('menuitem', { name: 'Log out' }).click()
  await expect.poll(async () => (await prefs()).deviceInUse).toBe(false)
})

test('verify email, receive an exact review link and follow a second assignment', async ({ page, baseURL, request }) => {
  test.setTimeout(80000)
  const messages: string[] = []
  const smtp = createServer(socket => {
    let buffer = ''
    let data: string | undefined
    socket.write('220 mail capture\r\n')
    socket.on('data', chunk => {
      buffer += chunk.toString()
      while (buffer.includes('\r\n')) {
        const end = buffer.indexOf('\r\n')
        const line = buffer.slice(0, end)
        buffer = buffer.slice(end + 2)
        if (data !== undefined && line !== '.') {
          data += line + '\r\n'
          continue
        }
        if (data !== undefined) {
          messages.push(data.replace(/=\r\n/g, '').replace(/=3D/g, '='))
          data = undefined
        }
        if (line === 'DATA') {
          data = ''
          socket.write('354 go\r\n')
        } else if (line === 'QUIT') socket.end('221 bye\r\n')
        else socket.write('250 ok\r\n')
      }
    })
  }).listen(18596, '127.0.0.1')
  await once(smtp, 'listening')
  try {
    const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
    // Do not trigger a production run if the browser lifecycle fixture failed.
    const db = process.env.E2E_POSTGRES
    if (!db) throw Error('Expected an isolated database')
    const { execFileSync } = await import('node:child_process')
    expect(execFileSync('docker', ['exec', db, 'psql', '-U', 'wormation', '-Atc',
      'SELECT count(*) FROM notification_destinations WHERE device_id IS NOT NULL'], { encoding: 'utf8' }).trim()).toBe('0')
    const transport = createTestTransport(baseURL ?? '')
    const { token } = await createClient(AuthService, transport).login(account)
    const caller = { headers: { Authorization: `Bearer ${token}` } }
    const flows = createClient(FlowService, transport)
    const runs = createClient(RunService, transport)
    const versions = createClient(VersionService, transport)
    const { flow } = await flows.saveFlow({ flow: {
      name: 'Confidential purchase',
      nodes: [{ id: 'start', type: 'trigger.webhook', configJson: '{"path":"notice-test"}' },
        ...['manager', 'finance'].map((id, i) => ({ id, type: 'core.approval', behaviorVersion: 2, x: (i + 1) * 250,
          configJson: JSON.stringify({ approverEmail: account.email, prompt: `${id}: PR-1044`, timeoutSeconds: 604800 }) }))],
      edges: [{ from: 'start', to: 'manager' }, { from: 'manager', fromPort: 'approved', to: 'finance' }],
    } }, caller)
    if (!flow) throw Error('Missing flow')
    await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: 1n }, caller)
    await versions.setFlowActive({ flowId: flow.id, expectedPublishedVersion: 1n, enabled: true }, caller)
    await page.goto('/profile#notifications')
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    const toggle = page.getByRole('switch', { name: 'Email me about new approvals' })
    await toggle.click()
    await expect.poll(() => messages.length).toBe(1)
    const code = messages[0]?.match(/approval emails: ([\w-]+)/)?.[1]
    if (!code) throw Error('Missing verification code')
    await page.getByLabel('Verification code').fill(code)
    await page.getByRole('button', { name: 'Verify email' }).click()
    await expect(toggle).toBeChecked()
    await page.getByLabel('Remind me one day before expiry').check()
    await expect(page.getByLabel('Remind me one day before expiry')).toBeEnabled()
    // The first sample on each page load intentionally establishes a silent
    // baseline. Wait for it before parking the next request.
    const sampled = () => page.waitForResponse(r => r.url().endsWith('/GetMyApprovalSummary') && r.ok())
    const baseline = sampled()
    await page.goto('/flows')
    await (await baseline).finished()
    await page.bringToFront()
    await expect.poll(() => page.evaluate(() => document.hasFocus())).toBe(true)
    const summary = async () => runs.getMyApprovalSummary({}, caller)
    const before = await summary()
    expect((await request.post('/webhook/default/notice-test', { data: {} })).status()).toBe(202)
    await expect.poll(async () => (await summary()).pending).toBe(before.pending + 1)
    const first = await summary()
    await page.evaluate(() => window.dispatchEvent(new Event('focus')))
    const badge = page.getByRole('navigation', { name: 'Main navigation' }).getByRole('link', { name: /Approvals/ })
    await expect(badge).toContainText(String(first.pending), { timeout: 18000 })
    await expect(page.getByText('New approval assigned to you', { exact: true })).toBeVisible()
    await page.setViewportSize({ width: 390, height: 844 })
    const menu = page.getByRole('button', { name: 'Open navigation' })
    await expect(menu).toContainText(String(first.pending))
    await menu.click()
    await expect(page.getByRole('link', { name: /Approvals/ })).toContainText(String(first.pending))
    await page.keyboard.press('Escape')
    await page.setViewportSize({ width: 1920, height: 1080 })
    await expect.poll(() => messages.length, { timeout: 10000 }).toBe(2)
    const url = `${baseURL}/approvals?run=${first.runId}&request=${first.approvalId}`
    expect(messages[1]).toContain(url)
    expect(messages[1]).not.toMatch(/PR-1044|Confidential purchase/)
    await page.context().clearCookies()
    await page.goto(url)
    const signedIn = sampled()
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await expect(page).toHaveURL(url)
    await (await signedIn).finished()
    await expect(page.getByText('manager: PR-1044').first()).toBeVisible()
    await runs.submitApprovalDecision({ approvalId: first.approvalId, outcome: 'approved' }, caller)
    await expect.poll(async () => (await summary()).approvalId).not.toBe(first.approvalId)
    await expect.poll(() => messages.length, { timeout: 10000 }).toBe(3)
    const second = await summary()
    expect(second.pending).toBe(first.pending)
    expect(messages[2]).toContain(`request=${second.approvalId}`)
    await page.evaluate(() => window.dispatchEvent(new Event('focus')))
    await page.getByRole('button', { name: 'Show new approvals' }).click({ timeout: 18000 })
    await expect(page.getByText('finance: PR-1044').first()).toBeVisible()
    const choice = page.getByRole('radio', { name: /Approve/ })
    await choice.check()
    expect((await request.post('/webhook/default/notice-test', { data: {} })).status()).toBe(202)
    await expect.poll(() => messages.length, { timeout: 10000 }).toBe(4)
    const concurrent = await summary()
    await page.evaluate(() => window.dispatchEvent(new Event('focus')))
    const opened = page.waitForEvent('popup')
    await page.getByRole('link', { name: 'Show new approvals in another tab' }).click()
    const inbox = await opened
    await expect(inbox.getByText('manager: PR-1044').first()).toBeVisible()
    await inbox.close()
    await expect(choice).toBeChecked()
    await runs.cancelRun({ runId: concurrent.runId }, caller)
    await runs.cancelRun({ runId: first.runId }, caller)
    await page.close()
    expect((await request.post('/webhook/default/notice-test', { data: {} })).status()).toBe(202)
    await expect.poll(() => messages.length, { timeout: 10000 }).toBe(5)
    const offline = await summary()
    expect(messages[4]).toContain(`run=${offline.runId}&request=${offline.approvalId}`)
    await runs.cancelRun({ runId: offline.runId }, caller)
    await runs.updateNotificationPreferences({ action: { case: 'disableEmail', value: true } }, caller)
    expect((await runs.getNotificationPreferences({}, caller)).emailEnabled).toBe(false)
  } finally { smtp.close() }
})
