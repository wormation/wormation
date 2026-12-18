import { Code, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { TableService } from '../src/gen/wormation/v1/table_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

test('browse the lazy topic catalog and change a standalone flow icon', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser smoke stack')
  const transport = createTestTransport(baseURL)
  const api = createClient(FlowService, transport)
  const tables = createClient(TableService, transport)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const credentials = createClient(AuthService, transport)
  const { token } = await credentials.login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const name = 'Shared picker fixture'
  const { flow } = await api.createFlow({ name }, auth)
  if (!flow) throw new Error('Expected the new flow')

  const full = await api.listFlowIconChoices({}, auth)
  expect(full.iconChoices.length).toBeGreaterThanOrEqual(2241)
  expect((await tables.listTableIconChoices({}, auth)).iconChoices).toEqual(full.iconChoices)
  expect((await tables.listTables({}, auth)).iconChoices).toHaveLength(21)
  const reader = await credentials.issueApiToken({ name: 'Icon catalog reader', scopes: ['flows:read'] }, auth)
  const readOnly = { headers: { Authorization: `Bearer ${reader.token}` } }
  expect((await api.listFlowIconChoices({}, readOnly)).iconChoices).toEqual(full.iconChoices)
  await expect(tables.listTableIconChoices({}, readOnly)).rejects.toMatchObject({ code: Code.PermissionDenied })
  await expect(api.updateFlowIcon({ id: flow.id, change: { case: 'clearIcon', value: true } }, readOnly))
    .rejects.toMatchObject({ code: Code.PermissionDenied })
  await expect(api.updateFlowIcon({ id: flow.id }, auth)).rejects.toMatchObject({ code: Code.InvalidArgument })
  await expect(api.updateFlowIcon({ id: flow.id, change: { case: 'setIcon', value: 'emoji:👩‍💻📊' } }, auth))
    .rejects.toMatchObject({ code: Code.InvalidArgument })

  const requests: string[] = []
  page.on('request', (request) => requests.push(new URL(request.url()).pathname))
  // Skip the shared smoke account's last-used filters.
  await page.goto('/flows?view=folders')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'Unfiled', exact: true }).click()
  const link = page.getByRole('link', { name, exact: true })
  await expect(link.locator('[data-resource-icon="workflow"]')).toBeVisible()
  expect(requests.some((path) => /ListFlowIconChoices|\/assets\/catalog-/.test(path))).toBe(false)

  const open = async () => {
    await page.getByRole('button', { name: `Actions for flow ${name}`, exact: true }).click()
    await page.getByRole('menuitem', { name: 'Edit icon', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: 'Edit icon' })
    await expect(dialog.getByRole('button', { name: 'Icon topic' })).toBeVisible()
    return dialog
  }
  let dialog = await open()
  expect(requests.some((path) => /\/assets\/catalog-/.test(path))).toBe(true)
  await expect(dialog.getByRole('radio')).toHaveCount(24)
  for (const topic of ['Communication', 'Connectivity']) {
    await dialog.getByRole('button', { name: 'Icon topic' }).click()
    await page.getByRole('option', { name: topic, exact: true }).click()
    await expect(dialog.getByRole('radio', { name: 'Antenna', exact: true })).toHaveCount(1)
  }
  const search = dialog.getByLabel('Search flow icons')
  await search.fill('bar-chart-horizontal')
  await expect(dialog.getByRole('radio', { name: 'Chart Bar', exact: true })).toHaveCount(1)
  await search.fill('zzzz no matching glyph yyyy')
  await expect(dialog.getByRole('status')).toContainText('No matching icons or emoji.')
  await search.fill('relational')
  await expect(dialog.getByRole('radio', { name: 'Database', exact: true })).toBeVisible()
  await search.fill('Woman technologist')
  await expect(dialog.getByRole('radio', { name: 'Woman technologist', exact: true })).toBeVisible()
  await search.fill('👩‍💻')
  await expect(dialog.getByRole('button', { name: 'Default flow icon' })).toBeVisible()
  await search.press('Tab')
  await expect(dialog.getByRole('radio', { name: 'Woman technologist' })).toBeFocused()
  await page.keyboard.press('Space')
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  await expect(link.locator('[data-resource-icon="workflow"]')).toBeVisible()

  await page.setViewportSize({ width: 390, height: 700 })
  await page.emulateMedia({ colorScheme: 'dark' })
  dialog = await open()
  await dialog.getByRole('button', { name: 'Emoji', exact: true }).click()
  await expect(dialog.getByRole('radio', { name: 'Woman technologist' })).toBeVisible()
  expect(await dialog.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true)
  await dialog.getByRole('radio', { name: 'Woman technologist' }).check()
  await page.route('**/wormation.v1.FlowService/UpdateFlowIcon', (route) => route.abort())
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(dialog.getByRole('alert')).toBeVisible()
  await expect(dialog.getByRole('radio', { name: 'Woman technologist' })).toBeChecked()
  await page.unroute('**/wormation.v1.FlowService/UpdateFlowIcon')
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(link.locator('[data-resource-icon="emoji:👩‍💻"]')).toBeVisible()

  await link.click()
  await expect(page.locator('[data-resource-icon="emoji:👩‍💻"]')).toBeVisible()
  const saved = (await api.getFlow({ id: flow.id }, auth)).flow
  expect(saved).toMatchObject({
    icon: 'emoji:👩‍💻',
    draftVersion: flow.draftVersion,
    publishedVersion: flow.publishedVersion,
    updatedAt: flow.updatedAt,
  })
  expect((await api.getFlow({ id: flow.id }, readOnly)).flow?.icon).toBe('emoji:👩‍💻')
  const versions = createClient(VersionService, transport)
  const { flow: restored } = await versions.restoreVersion({
    flowId: flow.id, version: flow.draftVersion, expectedDraftVersion: flow.draftVersion,
  }, auth)
  if (!restored) throw new Error('Expected the restored version')
  expect(restored.icon).toBe('emoji:👩‍💻')
  const { flow: published } = await versions.publishFlow({
    flowId: flow.id,
    expectedDraftVersion: restored.draftVersion,
    expectedPublishedVersion: restored.publishedVersion,
  }, auth)
  expect(published?.icon).toBe('emoji:👩‍💻')
  const { folder } = await api.saveFlowFolder({ name: 'Icon fixture folder' }, auth)
  if (!folder) throw new Error('Expected a new folder')
  await api.moveFlow({ id: flow.id, folderId: folder.id }, auth)
  await page.goto('/flows?view=flat')
  await expect(link.locator('[data-resource-icon="emoji:👩‍💻"]')).toBeVisible()
  await page.getByRole('button', { name: `Actions for flow ${name}`, exact: true }).click()
  await page.getByRole('menuitem', { name: 'Duplicate', exact: true }).click()
  await expect(page.getByRole('textbox', { name: 'Flow name' })).toHaveValue(`${name} copy`)
  await expect(page.locator('[data-resource-icon="workflow"]')).toBeVisible()
  await page.goto('/flows?view=flat')
  dialog = await open()
  await dialog.getByRole('button', { name: 'Default flow icon' }).click()
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(link.locator('[data-resource-icon="workflow"]')).toBeVisible()
  const beforeSettings = (await api.getFlow({ id: flow.id }, auth)).flow
  if (!beforeSettings) throw new Error('Expected the flow before editing its settings')
  expect(beforeSettings.icon).toBeUndefined()

  await link.click()
  const toolbar = page.getByRole('textbox', { name: 'Flow name', exact: true }).locator('..')
  const openSettings = async () => {
    await page.getByRole('button', { name: 'Flow settings', exact: true }).click()
    const settings = page.getByRole('dialog', { name: 'Flow settings' })
    await settings.getByRole('button', { name: 'Edit icon', exact: true }).click()
    await expect(settings.getByRole('button', { name: 'Icon topic' })).toBeVisible()
    return settings
  }
  let settings = await openSettings()
  await settings.getByLabel('Search flow icons').fill('Woman technologist')
  await settings.getByRole('radio', { name: 'Woman technologist', exact: true }).check()
  await settings.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(toolbar.locator('[data-resource-icon="workflow"]')).toBeVisible()

  settings = await openSettings()
  await settings.getByLabel('Search flow icons').fill('Woman technologist')
  const emoji = settings.getByRole('radio', { name: 'Woman technologist', exact: true })
  await expect(emoji).not.toBeChecked()
  await emoji.check()
  await page.route('**/wormation.v1.FlowService/UpdateFlowIcon', (route) => route.abort())
  const apply = settings.getByRole('button', { name: 'Apply settings', exact: true })
  await apply.click()
  await expect(settings.getByRole('alert').filter({ hasText: 'Could not update the flow icon' })).toBeVisible()
  await expect(emoji).toBeChecked()
  await page.unroute('**/wormation.v1.FlowService/UpdateFlowIcon')
  await apply.click()
  await expect(settings).toBeHidden()
  await expect(toolbar.locator('[data-resource-icon="emoji:👩‍💻"]')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  expect((await api.getFlow({ id: flow.id }, auth)).flow).toMatchObject({
    icon: 'emoji:👩‍💻',
    draftVersion: beforeSettings.draftVersion,
    publishedVersion: beforeSettings.publishedVersion,
    updatedAt: beforeSettings.updatedAt,
  })

  await page.reload()
  await expect(toolbar.locator('[data-resource-icon="emoji:👩‍💻"]')).toBeVisible()
  settings = await openSettings()
  await settings.getByRole('button', { name: 'Default flow icon' }).click()
  await settings.getByRole('button', { name: 'Apply settings', exact: true }).click()
  await expect(settings).toBeHidden()
  await expect(toolbar.locator('[data-resource-icon="workflow"]')).toBeVisible()
  expect((await api.getFlow({ id: flow.id }, auth)).flow?.icon).toBeUndefined()
})
