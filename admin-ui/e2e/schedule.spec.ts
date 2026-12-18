import { expect, test, type Page } from '@playwright/test'

async function open(page: Page, type: string, label: string, config = {}) {
  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const trigger = type === 'trigger.cron'
  const node = { id: 'clock', type, x: trigger ? 0 : 300, configJson: JSON.stringify(config) }
  await page.locator('input[type="file"]').setInputFiles({
    name: 'schedule.json', mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify({
      name: `Zone test ${label}`, nodes: trigger ? [node] : [{ id: 'start', type: 'trigger.start' }, node],
      edges: trigger ? [] : [{ from: 'start', to: 'clock' }],
    })),
  })
  const tile = page.locator('.rm-node').filter({ hasText: label }).locator('.node-tile')
  await tile.dblclick()
  return tile
}

async function choose(page: Page, search: string, expected: string) {
  const button = page.locator('#clock-timezone, #clock-timeZone')
  await button.click()
  const input = page.getByLabel('Search time zones')
  await expect(input).toBeFocused()
  await input.fill(search)
  await input.press('ArrowDown')
  await input.press('Enter')
  await expect(button).toContainText(expected)
}

test('save and reopen a guided weekday schedule with local wall time', async ({ page }) => {
  const tile = await open(page, 'trigger.cron', 'Schedule')
  await page.getByLabel('Repeat', { exact: false }).selectOption('Weekly')
  await choose(page, 'Europe/Berlin', 'Europe/Berlin')
  const sentence = page.getByText('Every weekday at 09:00 in Europe/Berlin.')
  await expect(sentence).toBeVisible()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await tile.dblclick()
  await expect(sentence).toBeVisible()
  await choose(page, 'new york', 'America/New_York')
  await page.getByRole('button', { name: 'Advanced (cron)' }).click()
  await expect(page.getByLabel('Cron expression')).toHaveValue('0 9 * * MON,TUE,WED,THU,FRI')
  await page.getByLabel('Cron expression').fill('bad 9 * * *')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.locator('.config [role=alert]').filter({ hasText: /invalid cron expression/ })).toBeVisible()
})

test('dismiss a failed search without changing Date & Time', async ({ page }) => {
  await open(page, 'core.dateTime', 'Date & Time')
  await page.locator('#clock-timezone').click()
  const input = page.getByLabel('Search time zones')
  await input.fill('not a real city')
  await expect(page.getByText('No matching time zones.')).toBeVisible()
  await input.press('Escape')
  await expect(page.locator('#clock-timezone')).toHaveText('Use flow default (UTC)')
  await choose(page, 'new york', 'America/New_York')
})

test('clear an optional Calendar zone', async ({ page }) => {
  await open(page, 'integration.googleCalendar', 'Google Calendar', {
    calendarId: 'primary', operation: 'create', summary: 'Meeting',
    start: '2026-03-30T09:00:00-04:00', end: '2026-03-30T10:00:00-04:00',
  })
  await choose(page, 'new york', 'America/New_York')
  const modes = page.getByLabel('IANA time zone (optional) value mode')
  await modes.getByText('Expression').click()
  await expect(page.locator('#clock-timeZone[contenteditable]')).toBeVisible()
  await modes.getByText('Plain').click()
  await expect(page.locator('#clock-timeZone')).toHaveText('America/New_York')
  await page.getByLabel('Clear time zone').click()
  await expect(page.locator('#clock-timeZone')).toHaveText('Select time zone…')
})
