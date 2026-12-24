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
