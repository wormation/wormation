import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

test('find an open webhook, copy its URL and return with the filter', async ({ baseURL, browser }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const path = 'webhook-overview-fixture'
  const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
    name: 'Webhook overview fixture',
    nodes: [{ id: 'web', name: 'Incoming order', type: 'trigger.webhook', x: 100, y: 120, configJson: JSON.stringify({ path }) }],
  } }, caller)
  if (!flow) throw new Error('Missing saved flow')
  const versions = createClient(VersionService, transport)
  const published = await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
  await versions.setFlowActive({ flowId: flow.id, enabled: true, expectedPublishedVersion: published.flow?.publishedVersion }, caller)

  const context = await browser.newContext({ baseURL, permissions: ['clipboard-read', 'clipboard-write'] })
  try {
    const page = await context.newPage()
    await page.goto('/flows')
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.getByRole('link', { name: 'Overview', exact: true }).click()
    await expect(page).toHaveURL(/\/flows\/health$/)
    await page.getByRole('navigation', { name: 'Flow overview' }).getByRole('link', { name: 'Webhooks' }).click()
    await expect(page).toHaveTitle('Webhooks · Wormation')
    await page.getByRole('button', { name: 'Show open' }).click()
    await page.getByRole('searchbox', { name: 'Search webhooks by path or flow' }).fill(path)
    await expect(page).toHaveURL(`/flows/webhooks?protection=open&q=${path}`)
    const row = page.getByRole('list', { name: 'Webhooks', exact: true }).getByRole('listitem')
    await expect(row).toHaveCount(1)
    await expect(row).toContainText('No authentication')
    const copy = row.getByRole('button', { name: 'Copy URL for Incoming order' })
    await copy.focus()
    await page.keyboard.press('Enter')
    await expect(page.getByText('URL copied')).toBeVisible()
    const url = await page.evaluate(() => navigator.clipboard.readText())
    expect(new URL(url).pathname).toBe(`/webhook/default/${path}`)

    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme })
      for (const width of [375, 1280]) {
        await page.setViewportSize({ width, height: 900 })
        await expect(copy).toBeInViewport()
        await page.evaluate(() => Promise.allSettled(document.getAnimations().map(({ finished }) => finished)))
        expect(await page.evaluate(() => [...document.querySelectorAll('*')]
          .filter(({ scrollWidth, clientWidth }) => scrollWidth > clientWidth + 1)
          .some(node => ['auto', 'scroll'].includes(getComputedStyle(node).overflowX)))).toBe(false)
        if (process.env.WEBHOOK_SCREENSHOTS) {
          await page.screenshot({ path: `${process.env.WEBHOOK_SCREENSHOTS}/${colorScheme}-${width}.png` })
        }
      }
    }

    await row.getByRole('link', { name: 'Webhook overview fixture' }).click()
    await expect(page.getByText('Production URL', { exact: true })).toBeVisible()
    await expect(page.getByText('No authentication', { exact: true })).toBeVisible()
    await page.goBack()
    await expect(page).toHaveURL(`/flows/webhooks?protection=open&q=${path}`)
    await expect(row).toHaveCount(1)
  } finally {
    await context.close()
  }
})

test('limit a webhook to IP addresses and see them in the list', async ({ baseURL, page }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const path = 'webhook-allowlist-fixture'
  const flows = createClient(FlowService, transport)
  const { flow } = await flows.saveFlow({ flow: {
    name: 'Webhook allowlist fixture',
    nodes: [{ id: 'web', name: 'Partner call', type: 'trigger.webhook', x: 100, y: 120, configJson: JSON.stringify({ path }) }],
  } }, caller)
  if (!flow) throw new Error('Missing saved flow')

  await page.goto(`/flows/${flow.id}?focusNode=web`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const field = page.getByLabel('Allowed IP addresses', { exact: true })
  await expect(page.getByText('Leave empty to allow all addresses.')).toBeVisible()
  await field.fill('203.0.113.7/24')
  const save = page.getByRole('button', { name: /^Save draft/ })
  await save.click()
  await expect(page.getByText('is not the first address of the range').first()).toBeVisible()
  await field.fill('203.0.113.0/24\n198.51.100.10-198.51.100.20\n2001:db8::10')
  await save.click()
  await expect.poll(async () => (await flows.getFlow({ id: flow.id }, caller)).flow?.nodes[0]?.configJson).toContain('198.51.100.20')

  const draft = (await flows.getFlow({ id: flow.id }, caller)).flow
  const versions = createClient(VersionService, transport)
  const published = await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: draft?.draftVersion }, caller)
  await versions.setFlowActive({ flowId: flow.id, enabled: true, expectedPublishedVersion: published.flow?.publishedVersion }, caller)
  const denied = await page.request.post(`/webhook/default/${path}`, { headers: { 'X-Forwarded-For': '203.0.113.5' } })
  expect(denied.status()).toBe(403)

  await page.goto(`/flows/webhooks?q=${path}`)
  const row = page.getByRole('list', { name: 'Webhooks', exact: true }).getByRole('listitem')
  await expect(row).toContainText('Protected')
  await expect(row).toContainText('IP allowlist')
  for (const entry of ['203.0.113.0/24', '198.51.100.10-198.51.100.20', '2001:db8::10']) {
    await expect(row.getByText(entry, { exact: true })).toBeVisible()
  }
  for (const [width, colorScheme] of [[375, 'dark'], [1280, 'light']] as const) {
    await page.emulateMedia({ colorScheme })
    await page.setViewportSize({ width, height: 900 })
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true)
    if (process.env.WEBHOOK_SCREENSHOTS) await page.screenshot({ path: `${process.env.WEBHOOK_SCREENSHOTS}/allowlist-${width}.png` })
  }
  await row.getByRole('link', { name: 'Webhook allowlist fixture' }).click()
  await expect(page.getByText('IP allowlist', { exact: true })).toBeVisible()
})
