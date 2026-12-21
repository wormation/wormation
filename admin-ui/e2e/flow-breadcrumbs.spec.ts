import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'

test('follow sub-flow breadcrumbs and protect unsaved changes', async ({ baseURL, page }) => {
  if (!baseURL) throw new Error('The browser smoke test needs a base URL')
  const credentials = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(credentials)
  const client = createClient(FlowService, transport)

  async function saveFlow(name: string, childId?: string, id?: string) {
    const configJson = childId ? JSON.stringify({ flowId: childId }) : ''
    const { flow } = await client.saveFlow({
      flow: {
        id,
        name,
        nodes: [
          { id: 'start', type: 'trigger.subflow' },
          ...(childId ? [{ id: 'call', type: 'core.executeFlow', configJson, x: 240 }] : []),
        ],
        edges: childId ? [{ from: 'start', to: 'call' }] : [],
      },
    }, { headers: { authorization: `Bearer ${token}` } })
    if (!flow) throw new Error(`Could not create fixture flow: ${name}`)
    return flow.id
  }

  const leaf = await saveFlow('Breadcrumb shared flow')
  const middle = await saveFlow('Breadcrumb middle caller', leaf)
  const root = await saveFlow('Breadcrumb root caller', middle)
  await saveFlow('Breadcrumb other caller', leaf)
  await saveFlow('Breadcrumb shared flow', middle, leaf)

  await page.goto(`/flows/${root}`)
  await page.getByLabel('Email', { exact: true }).fill(credentials.email)
  await page.getByLabel('Password', { exact: true }).fill(credentials.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()

  const breadcrumbs = page.getByRole('navigation', { name: 'Flow breadcrumbs' })
  const current = breadcrumbs.locator('[aria-current="page"]')
  const flowName = page.getByRole('textbox', { name: 'Flow name' })
  const canvas = page.getByRole('region', { name: 'Flow canvas' })
  const executeFlow = canvas.locator('.rm-node').filter({ hasText: 'Execute Flow' }).locator('.node-tile')
  const openSubflow = page.getByRole('link', { name: 'Open sub-flow' })

  await expect(current).toHaveText('Breadcrumb root caller')
  await executeFlow.dblclick()
  await openSubflow.click()
  await expect(current).toHaveText('Breadcrumb middle caller')
  await expect(breadcrumbs.getByRole('link', { name: 'Breadcrumb root caller' })).toBeVisible()
  await executeFlow.dblclick()
  await openSubflow.click()
  await expect(current).toHaveText('Breadcrumb shared flow')
  await expect(breadcrumbs.getByRole('link', { name: 'Breadcrumb middle caller' })).toBeVisible()

  await executeFlow.dblclick()
  await openSubflow.click()
  await expect(current).toHaveText('Breadcrumb middle caller')
  await expect(breadcrumbs.getByRole('link')).toHaveCount(2)
  await page.goBack()
  await expect(current).toHaveText('Breadcrumb shared flow')

  await page.reload()
  await expect(breadcrumbs.getByRole('link', { name: 'Breadcrumb root caller' })).toBeVisible()
  await page.goBack()
  await expect(current).toHaveText('Breadcrumb middle caller')
  await page.goForward()
  await expect(current).toHaveText('Breadcrumb shared flow')

  await page.setViewportSize({ width: 520, height: 800 })
  const ancestors = breadcrumbs.getByRole('button', { name: 'Show ancestor flows' })
  await ancestors.press('Enter')
  const rootItem = page.getByRole('menuitem', { name: 'Breadcrumb root caller' })
  await expect(rootItem).toBeFocused()
  await rootItem.press('Enter')
  await expect(current).toHaveText('Breadcrumb root caller')
  await expect(breadcrumbs.getByRole('link')).toHaveCount(1)

  await page.setViewportSize({ width: 1440, height: 900 })
  await executeFlow.dblclick()
  await flowName.fill('Unsaved breadcrumb draft')
  page.once('dialog', (dialog) => dialog.dismiss())
  await openSubflow.click()
  await expect(current).toHaveText('Unsaved breadcrumb draft')
  await expect(page).toHaveURL(new RegExp(`/flows/${root}$`))
  page.once('dialog', (dialog) => dialog.accept())
  await openSubflow.click()
  await expect(current).toHaveText('Breadcrumb middle caller')

  const debug = page.getByRole('button', { name: 'Debug', exact: true })
  const canvasBounds = await canvas.boundingBox()
  const debugBounds = await debug.boundingBox()
  expect(debugBounds?.y).toBeGreaterThanOrEqual((canvasBounds?.y ?? 0) + (canvasBounds?.height ?? 0))
  await debug.press('Enter')
  await expect(debug).toHaveAttribute('aria-expanded', 'true')
  await page.getByRole('button', { name: 'Close Debug' }).click()
  await expect(debug).toBeFocused()
  await expect(debug).toHaveAttribute('aria-expanded', 'false')
  await expect(page.getByRole('button', { name: 'Flow assistant' })).toHaveCount(0)
  const versions = page.getByRole('button', { name: 'Version history' })
  await expect(versions).toHaveText('')
  await versions.click()
  await expect(page.getByRole('dialog', { name: 'Version history' })).toBeVisible()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Run input' }).click()
  await expect(page.getByRole('dialog')).toBeVisible()
  await page.keyboard.press('Escape')

  const flows = breadcrumbs.getByRole('link', { name: 'Flows', exact: true })
  await flowName.fill('Unsaved middle caller')
  page.once('dialog', (dialog) => dialog.dismiss())
  await flows.click()
  await expect(current).toHaveText('Unsaved middle caller')
  page.once('dialog', (dialog) => dialog.accept())
  await flows.click()
  await expect(page).toHaveURL(/\/flows(?:\?|$)/)
  await page.goto('/flows?view=folders&q=Breadcrumb+other+caller')
  await page.getByRole('button', { name: 'Sub-flows called by Breadcrumb other caller' }).click()
  await page.getByRole('link', { name: 'Breadcrumb shared flow' }).click()
  await expect(current).toHaveText('Breadcrumb shared flow')
  await expect(breadcrumbs.getByRole('link', { name: 'Breadcrumb other caller' })).toBeVisible()

  await page.goto(`/flows/${leaf}`)
  await expect(current).toHaveText('Breadcrumb shared flow')
  await expect(breadcrumbs.getByRole('link')).toHaveCount(1)
  await page.goto(`/flows/${leaf}?via=${middle}&via=00000000-0000-0000-0000-000000000000`)
  await expect(breadcrumbs.getByRole('link', { name: 'Breadcrumb middle caller' })).toBeVisible()
  await expect(breadcrumbs.getByRole('link')).toHaveCount(2)
  await page.goto(`/flows/${leaf}?via=${middle}&via=invalid`)
  await expect(current).toHaveText('Breadcrumb shared flow')
  await expect(breadcrumbs.getByRole('link')).toHaveCount(1)
})

test('browse folders and switch flows directly from the breadcrumb', async ({ baseURL, page }) => {
  if (!baseURL) throw new Error('The browser smoke test needs a base URL')
  const credentials = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login(credentials)
  const client = createClient(FlowService, transport)
  const options = { headers: { authorization: `Bearer ${token}` } }
  const { folder: parent } = await client.saveFlowFolder({ name: 'Breadcrumb filing' }, options)
  if (!parent) throw new Error('Could not create the parent folder')
  const { folder: leaf } = await client.saveFlowFolder({ name: 'Nested filing', parentId: parent.id }, options)
  if (!leaf) throw new Error('Could not create the subfolder')
  const { flow } = await client.createFlow({ name: 'Filed breadcrumb flow', folderId: leaf.id }, options)
  if (!flow) throw new Error('Could not create the filed flow')
  const { flow: sibling } = await client.createFlow({ name: 'Sibling breadcrumb flow', folderId: leaf.id }, options)
  const { flow: parentFlow } = await client.createFlow({ name: 'Parent breadcrumb flow', folderId: parent.id }, options)
  if (!sibling || !parentFlow) throw new Error('Could not create the other folder flows')

  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email', { exact: true }).fill(credentials.email)
  await page.getByLabel('Password', { exact: true }).fill(credentials.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()

  const breadcrumbs = page.getByRole('navigation', { name: 'Flow breadcrumbs' })
  const current = breadcrumbs.locator('[aria-current="page"]')
  const flowLink = page.getByRole('link', { name: flow.name, exact: true })
  await expect(breadcrumbs.getByRole('link')).toHaveText(['Flows', parent.name, leaf.name])

  const leafMenu = breadcrumbs.getByRole('button', { name: `Show flows in ${leaf.name}` })
  const siblingItem = page.getByRole('menuitem', { name: sibling.name })
  await page.route('**/wormation.v1.FlowService/ListFlows', (route) => route.fulfill({ status: 503 }), { times: 1 })
  await leafMenu.press('Enter')
  const folderMenu = page.getByRole('menu', { name: `Show flows in ${leaf.name}` })
  await expect(folderMenu).not.toHaveCSS('background-color', 'rgba(0, 0, 0, 0)')
  await expect(page.getByText('Could not load flows.')).toBeVisible()
  await page.getByRole('menuitem', { name: 'Retry' }).click()
  await expect(siblingItem).toBeVisible()
  await expect(page.getByRole('menuitem', { name: flow.name })).toHaveAttribute('aria-current', 'page')
  await expect(page.getByRole('menuitem', { name: parentFlow.name })).toHaveCount(0)
  await page.keyboard.press('Escape')

  await page.getByRole('textbox', { name: 'Flow name' }).fill('Unsaved folder flow')
  await leafMenu.click()
  const discard = page.waitForEvent('dialog').then((dialog) => dialog.dismiss())
  await Promise.all([discard, siblingItem.click()])
  await expect(current).toHaveText('Unsaved folder flow')
  await leafMenu.click()
  const confirm = page.waitForEvent('dialog').then((dialog) => dialog.accept())
  await Promise.all([confirm, siblingItem.click()])
  await expect(current).toHaveText(sibling.name)
  await page.goBack()

  await breadcrumbs.getByRole('link', { name: parent.name, exact: true }).click()
  await expect(page).toHaveURL((url) => url.pathname === '/flows' && url.searchParams.get('folder') === parent.id)
  await expect(page.getByRole('link', { name: parentFlow.name, exact: true })).toBeVisible()
  await expect(flowLink).toHaveCount(0)
  await page.getByRole('link', { name: leaf.name, exact: true }).click()
  await expect(flowLink).toBeVisible()

  await flowLink.click()
  await page.setViewportSize({ width: 520, height: 800 })
  const more = breadcrumbs.getByRole('button', { name: 'Show parent folders' })
  await more.press('Enter')
  const parentItem = page.getByRole('menuitem', { name: parent.name, exact: true })
  await expect(parentItem).toBeFocused()
  await parentItem.press('ArrowRight')
  const parentFlowItem = page.getByRole('menuitem', { name: parentFlow.name, exact: true })
  await expect(parentFlowItem).toBeVisible()
  await expect(page.getByRole('menu').filter({ has: parentFlowItem })).not.toHaveCSS('background-color', 'rgba(0, 0, 0, 0)')
  await expect(siblingItem).toHaveCount(0)
  await parentFlowItem.press('Enter')
  await expect(current).toHaveText(parentFlow.name)
  await page.goBack()
  const leafLink = breadcrumbs.getByRole('link', { name: leaf.name, exact: true })
  await expect(leafLink).toBeVisible()

  // The target stays visible even if it is emptied while the editor is open.
  await client.moveFlow({ id: flow.id, folderId: parent.id }, options)
  await client.moveFlow({ id: sibling.id, folderId: parent.id }, options)
  await leafMenu.click()
  await expect(page.getByText('No flows in this folder.')).toBeVisible()
  await page.getByRole('menuitem', { name: 'Open folder in Flows' }).click()
  await expect(page).toHaveURL((url) => url.pathname === '/flows' && url.searchParams.get('folder') === leaf.id)
  const path = page.getByRole('navigation', { name: 'Flow folders' })
  await expect(path.getByRole('link', { name: parent.name, exact: true })).toBeVisible()
  await expect(path.locator('[aria-current]')).toHaveText(leaf.name)
  await expect(page.getByText('This folder is empty.')).toBeVisible()

  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/flows/${flow.id}`)
  await expect(breadcrumbs.getByRole('link')).toHaveText(['Flows', parent.name])
  await page.getByRole('button', { name: 'Flow settings', exact: true }).click()
  const settings = page.getByRole('dialog', { name: 'Flow settings' })
  await settings.getByRole('combobox', { name: 'Folder', exact: true }).click()
  await page.getByRole('option', { name: `${parent.name} › ${leaf.name}`, exact: true }).click()
  await settings.getByRole('button', { name: 'Apply settings', exact: true }).click()
  await expect(breadcrumbs.getByRole('link')).toHaveText(['Flows', parent.name, leaf.name])
})
