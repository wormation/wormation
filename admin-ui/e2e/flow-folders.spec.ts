import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'

import { presets } from '../src/appearance/presets'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { ColorSchemeMode, SystemService } from '../src/gen/wormation/v1/system_pb'
import { createTestTransport } from './transport'

test('browse one level, search within a branch and move back up', async ({ baseURL, page }) => {
  if (!baseURL) throw new Error('Missing smoke test URL')
  const credentials = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(credentials)
  const api = createClient(FlowService, transport)
  const auth = { headers: { authorization: `Bearer ${token}` } }
  async function folder(name: string, parentId?: string) {
    const result = await api.saveFlowFolder({ name, parentId }, auth)
    if (!result.folder) throw new Error(`Missing folder ${name}`)
    return result.folder.id
  }
  const sales = await folder('Sales')
  const europe = await folder('Europe', sales)
  const returns = await folder('Returns', sales)
  const support = await folder('Support')
  const other = await folder('Europe', support)
  await api.createFlow({ name: 'Directory root' }, auth)
  await api.createFlow({ name: 'Directory orders', folderId: sales }, auth)
  await api.createFlow({ name: 'Directory tickets', folderId: support }, auth)
  const { flow: target } = await api.saveFlow({
    folderId: other, flow: { name: 'Shared validation', nodes: [{ id: 'start', type: 'trigger.subflow' }] },
  }, auth)
  if (!target) throw new Error('Missing sub-flow')
  await api.saveFlow({
    folderId: europe, flow: {
      name: 'Regional sales',
      nodes: [
        { id: 'start', type: 'trigger.start' },
        { id: 'call', type: 'core.executeFlow', configJson: JSON.stringify({ flowId: target.id }) },
      ],
      edges: [{ from: 'start', to: 'call' }],
    },
  }, auth)
  await api.createFlow({ name: 'Regional support', folderId: other }, auth)

  await page.goto('/flows?view=folders')
  await page.getByLabel('Email', { exact: true }).fill(credentials.email)
  await page.getByLabel('Password', { exact: true }).fill(credentials.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const path = page.getByRole('navigation', { name: 'Flow folders' })
  const current = path.locator('[aria-current="page"]')
  const row = (name: string) => page.locator('tbody').getByRole('link', { name, exact: true })
  const rows = page.locator('tbody a')
  const search = page.getByRole('searchbox')
  const includeSubfolders = page.getByRole('checkbox', { name: 'Include subfolders' })
  await expect(row('Directory root')).toBeVisible()
  await expect(row('Directory orders')).toHaveCount(0)
  await expect(row('Europe')).toHaveCount(0)
  await row('Sales').press('Enter')
  await expect(rows).toHaveText(['Europe', 'Returns', 'Directory orders'])
  await expect(includeSubfolders).not.toBeChecked()
  await includeSubfolders.check()
  await expect(rows).toHaveText(['Europe', 'Returns', 'Directory orders', 'Regional sales'])
  await expect(page.getByText('Sales › Europe', { exact: true })).toBeVisible()
  await includeSubfolders.uncheck()
  await expect(rows).toHaveText(['Europe', 'Returns', 'Directory orders'])
  await page.goBack()
  await expect(row('Regional sales')).toBeVisible()
  await page.goBack()
  await expect(rows).toHaveText(['Europe', 'Returns', 'Directory orders'])
  await row('Europe').press('Enter')
  await expect(rows).toHaveText(['Regional sales'])
  const deepLink = page.url()
  await page.goBack()
  await expect(row('Europe')).toBeFocused()
  await page.goForward()
  await page.reload()
  await expect(current).toHaveText('Europe')
  await page.getByRole('button', { name: 'Sub-flows called by Regional sales' }).click()
  await expect(row('Shared validation')).toBeVisible()
  await page.getByRole('checkbox', { name: 'Select all visible flows' }).check()
  await expect(page.getByText('1 selected', { exact: true })).toBeVisible()
  await expect(page.getByRole('checkbox', { name: 'Select flow Shared validation' })).toHaveCount(0)
  await row('Regional sales').click()
  await expect(page.getByRole('textbox', { name: 'Flow name' })).toHaveValue('Regional sales')
  await page.goBack()
  await path.getByRole('link', { name: 'Sales' }).press('Enter')
  await expect(row('Europe')).toBeFocused()
  await row('Returns').click()
  await expect(page.getByText('This folder is empty.')).toBeVisible()
  await path.getByRole('link', { name: 'Flows', exact: true }).click()
  await search.fill('Regional')
  await expect(row('Regional support')).toBeVisible()
  await expect(row('Regional sales')).toBeVisible()
  await row('Sales').click()
  await expect(rows).toHaveText(['Europe', 'Returns', 'Regional sales'])
  await expect(page.getByText('Sales › Europe', { exact: true })).toBeVisible()
  await includeSubfolders.uncheck()
  await expect(page.getByText('No matching flows.')).toBeVisible()
  await page.getByRole('button', { name: 'Save view', exact: true }).click()
  await page.getByLabel('View name').fill('Direct sales')
  await page.getByLabel('View name').press('Enter')
  await expect(page.getByRole('dialog')).toBeHidden()
  await page.getByRole('button', { name: 'Clear filters' }).click()
  await expect(rows).toHaveText(['Europe', 'Returns', 'Directory orders'])
  await page.getByText('Flat list', { exact: true }).click()
  await expect(page.getByRole('combobox', { name: 'Filter by folder' })).toContainText('Sales')
  await page.getByRole('combobox', { name: 'Saved views' }).click()
  await page.getByRole('option', { name: 'Direct sales' }).click()
  await expect(current).toHaveText('Sales')
  await expect(page.getByText('No matching flows.')).toBeVisible()
  await page.getByRole('button', { name: 'Clear filters' }).click()
  await page.getByTitle('Drag flow Directory orders').dragTo(row('Europe'))
  await expect(row('Directory orders')).toHaveCount(0)
  await page.goto(deepLink)
  await expect(current).toHaveText('Europe')
  await page.getByTitle('Drag flow Directory orders').dragTo(path.getByRole('link', { name: 'Sales' }))
  await expect(rows).toHaveText(['Regional sales'])
  await path.getByRole('link', { name: 'Sales' }).click()
  await expect(row('Directory orders')).toBeVisible()

  await page.goto(`/flows?folder=${returns}`)
  await path.getByRole('button', { name: 'Actions for folder Returns' }).click()
  await page.getByRole('menuitem', { name: 'Edit folder' }).click()
  await page.getByLabel('Folder name').fill('Refunds')
  await page.getByRole('dialog').getByRole('button', { name: 'Save', exact: true }).click()
  await expect(current).toHaveText('Refunds')
  await path.getByRole('button', { name: 'Actions for folder Refunds' }).click()
  await page.getByRole('menuitem', { name: 'Delete folder' }).click()
  await page.getByRole('button', { name: 'Delete', exact: true }).click()
  await expect(current).toHaveText('Sales')
  await expect(rows).toHaveText(['Europe', 'Directory orders'])
  await page.goto(`/flows?folder=${returns}`)
  await expect(page.getByRole('alert')).toContainText('Folder unavailable')
  await expect(page.getByRole('button', { name: 'New flow', exact: true })).toBeDisabled()
  await page.route('**/wormation.v1.FlowService/ListFlows', (route) => route.abort(), { times: 1 })
  await page.getByRole('button', { name: 'Go to Flows' }).click()
  await page.getByRole('button', { name: 'Retry' }).click()
  await expect(row('Directory root')).toBeVisible()
  await page.setViewportSize({ width: 390, height: 800 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.goto(deepLink)
  await expect(path.getByRole('link', { name: 'Sales' })).toBeVisible()
  await expect(current).toHaveText('Europe')
  await path.getByRole('button', { name: 'Show parent folders' }).press('Enter')
  await page.getByRole('menuitem', { name: 'Flows', exact: true }).press('Enter')
  await expect(current).toHaveText('Flows')
  const system = createClient(SystemService, transport)
  const { scheme } = await system.createCustomColorScheme({
    name: 'Folder focus', mode: ColorSchemeMode.DARK, tokens: { ...presets['default-dark'], ring: '#ffac61' },
  }, auth)
  if (!scheme) throw new Error('Missing color scheme')
  try {
    await page.evaluate(id => localStorage.setItem('rustmation.appearance', JSON.stringify({
      mode: 'dark', darkScheme: `custom-${id}`,
    })), scheme.id)
    await page.reload()
    await expect(row('Sales')).toHaveCSS('--scheme-ring', '#ffac61')
    await row('Sales').press('Enter')
    await row('Europe').press('Enter')
    await path.getByRole('link', { name: 'Sales' }).press('Enter')
    await expect(row('Europe')).toBeFocused()
    await expect(row('Europe')).not.toHaveCSS('box-shadow', 'none')
  } finally {
    await system.deleteCustomColorScheme({ id: scheme.id }, auth)
  }

  await page.setViewportSize({ width: 1920, height: 1080 })
  const nav = page.getByRole('navigation', { name: 'Main navigation' })
  await includeSubfolders.check()
  await nav.getByRole('link', { name: 'Executions', exact: true }).click()
  await expect(page).toHaveURL(/\/executions(?:\?|$)/)
  await nav.getByRole('link', { name: 'Flows', exact: true }).click()
  await expect(current).toHaveText('Sales')
  await expect(includeSubfolders).toBeChecked()
  await expect(row('Regional sales')).toBeVisible()
  await page.goto('/flows?view=folders')
  await expect(current).toHaveText('Flows')
  await expect(includeSubfolders).toBeChecked()
  await expect(row('Regional sales')).toBeVisible()
})
