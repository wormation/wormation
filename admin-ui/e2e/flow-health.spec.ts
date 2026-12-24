import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { createTestTransport } from './transport'

test('find a failing flow, open its execution and return to the filtered list', async ({ baseURL, page, request }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const caller = { headers: { Authorization: `Bearer ${token}` } }
  const publish = async (name: string, path: string, fails: boolean) => {
    const { flow } = await createClient(FlowService, transport).saveFlow({ flow: {
      name,
      nodes: [
        { id: 'web', name: 'Incoming order', type: 'trigger.webhook', x: 100, y: 120, configJson: JSON.stringify({ path }) },
        ...fails ? [{
          id: 'load', name: 'Load customer', type: 'core.http', x: 400, y: 120,
          configJson: JSON.stringify({ url: 'http://127.0.0.1:18382/missing' }),
        }] : [],
      ],
      edges: fails ? [{ from: 'web', to: 'load' }] : [],
    } }, caller)
    if (!flow) throw new Error('Missing saved flow')
    const versions = createClient(VersionService, transport)
    const published = await versions.publishFlow({ flowId: flow.id, expectedDraftVersion: flow.draftVersion }, caller)
    await versions.setFlowActive({ flowId: flow.id, enabled: true, expectedPublishedVersion: published.flow?.publishedVersion }, caller)
    for (let call = 0; call < 2; call++) {
      expect((await request.post(`/webhook/default/${path}`, { data: {} })).status()).toBe(202)
    }
  }
  await publish('Triage fixture failing', 'triage-failing', true)
  await publish('Triage fixture healthy', 'triage-healthy', false)

  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('link', { name: 'Overview', exact: true }).click()
  const attention = page.getByRole('region', { name: 'Needs attention', exact: true })
  const problems = attention.getByRole('list', { name: 'Problems in Triage fixture failing' })
  await expect(async () => {
    await page.getByRole('button', { name: 'Refresh', exact: true }).click()
    await expect(problems).toContainText('The last 2 executions failed, most recently at “Load customer”.', { timeout: 1000 })
  }).toPass()
  await expect(problems).toContainText('404')
  await expect(page.getByRole('region', { name: 'Healthy', exact: true })
    .getByRole('link', { name: 'Triage fixture healthy' })).toBeVisible()

  if (process.env.HEALTH_SCREENSHOTS) await page.screenshot({ path: `${process.env.HEALTH_SCREENSHOTS}/all.png` })
  await page.getByRole('group', { name: 'Filter by health' }).getByRole('button', { name: /Needs attention/ }).press('Enter')
  await page.getByRole('searchbox', { name: 'Search published flows' }).fill('triage')
  await expect(page).toHaveURL('/flows/health?state=attention&q=triage')
  await expect(page.getByRole('link', { name: 'Triage fixture healthy' })).toHaveCount(0)
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const width of [375, 1280]) {
      await page.setViewportSize({ width, height: 900 })
      await expect(problems).toBeVisible()
      await page.evaluate(() => Promise.allSettled(document.getAnimations().map(({ finished }) => finished)))
      expect(await page.evaluate(() => [...document.querySelectorAll('*')]
        .filter(({ scrollWidth, clientWidth }) => scrollWidth > clientWidth + 1)
        .some(node => ['auto', 'scroll'].includes(getComputedStyle(node).overflowX)))).toBe(false)
      if (process.env.HEALTH_SCREENSHOTS) {
        await page.screenshot({ path: `${process.env.HEALTH_SCREENSHOTS}/${colorScheme}-${width}.png` })
      }
    }
  }
  await problems.getByRole('link', { name: 'Open execution: Triage fixture failing' }).click()
  await expect(page).toHaveURL(/\/flows\/[^/]+\?run=/)
  await page.goBack()
  await expect(page).toHaveURL('/flows/health?state=attention&q=triage')
  await expect(problems).toBeVisible()
})
