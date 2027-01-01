import { readFile } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'

import { expect, test } from '@playwright/test'

test('import JSON and export only selected flows as a bundle', async ({ page }) => {
  await page.goto('/flows?view=flat')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Import JSON' })).toBeVisible()

  const file = page.locator('input[type="file"]')
  const examples = new URL('../../examples/node-smoke-tests/', import.meta.url)
  const pair = fileURLToPath(new URL('14-15-subflow-round-trip.json', examples))
  await file.setInputFiles(pair)
  await expect(page.getByRole('heading', { name: 'This file is a flow bundle' })).toBeVisible()
  await page.goto('/admin/settings/environments')
  await page.getByLabel('Bundle JSON').setInputFiles(pair)
  await page.getByRole('button', { name: 'Import bundle' }).click()
  await expect(page.getByText('Imported 2 inactive draft(s)')).toBeVisible()
  await page.goto('/flows?view=flat')
  await expect(page.getByRole('link', { name: '14 · Sub-flow — echo target', exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: '15 · Execute Flow — child round trip', exact: true })).toBeVisible()

  await page.goto('/admin/settings/environments')
  await page.getByLabel('Bundle JSON').setInputFiles(fileURLToPath(new URL('23-base64-file-round-trip.json', examples)))
  await page.getByRole('button', { name: 'Import bundle' }).click()
  await page.getByRole('link', { name: 'Open imported draft' }).click()
  const name = page.getByRole('textbox', { name: 'Flow name' })
  await expect(name).toHaveValue('23 · Base64 file round trip')

  await page.goto('/flows?view=flat')
  await file.setInputFiles({
    name: 'single-flow.json',
    mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify({
      name: 'Single flow export',
      nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' }],
    })),
  })
  await expect(name).toHaveValue('Single flow export')

  await page.goto('/flows?view=flat')
  const exportBundle = page.getByRole('button', { name: 'Export bundle', exact: true })
  await expect(exportBundle).toBeHidden()
  await page.getByRole('checkbox', { name: 'Select flow 14 · Sub-flow — echo target', exact: true }).check()
  await page.getByRole('checkbox', { name: 'Select flow 15 · Execute Flow — child round trip', exact: true }).check()
  await expect(exportBundle).toHaveCount(0)
  await page.goto('/admin/settings/environments')
  await page.getByRole('checkbox', { name: '14 · Sub-flow — echo target' }).check()
  await page.getByRole('checkbox', { name: '15 · Execute Flow — child round trip' }).check()
  const download = page.waitForEvent('download')
  await exportBundle.click()
  const exported = await download
  expect(exported.suggestedFilename()).toBe('wormation-flows.bundle.json')
  const path = await exported.path()
  if (!path) throw new Error('The flow bundle download is missing')
  const bundle: unknown = JSON.parse(await readFile(path, 'utf8'))
  expect(bundle).toHaveProperty('flows.length', 2)
  expect(bundle).toMatchObject({
    format: 1,
    flows: expect.arrayContaining([
      expect.objectContaining({ name: '14 · Sub-flow — echo target' }),
      expect.objectContaining({ name: '15 · Execute Flow — child round trip' }),
    ]),
    variables: {},
  })
})

test('move only selected flows to a folder and back to Unfiled', async ({ page }) => {
  await page.goto('/flows?view=folders')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()

  await page.getByRole('button', { name: 'New folder', exact: true }).click()
  await page.getByRole('textbox', { name: 'Folder name' }).fill('Bulk destination')
  await page.getByRole('dialog').getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByRole('dialog')).toBeHidden()

  for (const name of ['Bulk move first', 'Bulk move second']) {
    await page.getByRole('button', { name: 'New flow', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Add a node after Start', exact: true })).toBeVisible()
    await page.getByRole('textbox', { name: 'Flow name' }).fill(name)
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    await page.goto('/flows?view=folders')
  }

  await page.getByRole('searchbox').fill('Bulk move')
  await expect(page.getByRole('checkbox', { name: /^Select flow / })).toHaveCount(2)
  const first = page.getByRole('checkbox', { name: 'Select flow Bulk move first' })
  const selectVisible = page.getByRole('checkbox', { name: 'Select all visible flows' })
  await first.focus()
  await first.press('Space')
  await expect(selectVisible).toHaveJSProperty('indeterminate', true)
  await expect(page.getByText('1 selected', { exact: true })).toBeVisible()
  await selectVisible.check()
  await expect(selectVisible).toHaveJSProperty('indeterminate', false)
  await expect(page.getByText('2 selected', { exact: true })).toBeVisible()

  await page.getByRole('button', { name: 'Move to folder', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Move selected flows' })
  const submit = dialog.getByRole('button', { name: 'Move 2 flows', exact: true })
  await expect(submit).toBeDisabled()
  await dialog.getByRole('combobox', { name: 'Destination folder' }).click()
  await page.getByRole('option', { name: 'Bulk destination', exact: true }).click()
  await page.route('**/wormation.v1.FlowService/MoveFlows', (route) => route.fulfill({ status: 503 }), { times: 1 })
  await submit.click()
  await expect(dialog.getByRole('alert')).toBeVisible()
  await submit.click()
  await expect(dialog).toBeHidden()
  await expect(page.getByText('2 selected', { exact: true })).toBeHidden()

  await page.getByText('Flat list', { exact: true }).click()
  const matchingRows = page.getByRole('row').filter({ has: page.getByRole('link', { name: /^Bulk move / }) })
  await expect(matchingRows.filter({ hasText: 'Bulk destination' })).toHaveCount(2)
  await selectVisible.check()
  await page.getByRole('button', { name: 'Move to folder', exact: true }).click()
  await dialog.getByRole('combobox', { name: 'Destination folder' }).click()
  await page.getByRole('option', { name: 'Unfiled', exact: true }).click()
  await submit.click()
  await expect(dialog).toBeHidden()
  await expect(matchingRows.filter({ hasText: 'Unfiled' })).toHaveCount(2)

  await page.getByRole('button', { name: 'Clear filters', exact: true }).click()
  await page.getByText('Folders', { exact: true }).click()
  const handle = page.getByTitle('Drag flow Bulk move first')
  await expect(handle).toHaveAttribute('draggable', 'true')
  // Start the drag on the handle before scrolling to a folder outside the viewport.
  // Otherwise Chromium can pick up the row that scrolls under the pressed pointer.
  await handle.hover()
  await page.mouse.down()
  await handle.hover({ position: { x: 2, y: 2 } })
  await page.getByRole('link', { name: 'Bulk destination', exact: true }).hover()
  await page.mouse.up()
  await expect(page.getByText('Moved Bulk move first to Bulk destination', { exact: true })).toBeVisible()
  await page.goto('/flows?view=flat&q=Bulk+move')
  await expect(matchingRows.filter({ hasText: 'Bulk move first' })).toContainText('Bulk destination')
  await expect(matchingRows.filter({ hasText: 'Bulk move second' })).toContainText('Unfiled')
})

test('keep tags in their own column without increasing flow row height', async ({ page }) => {
  await page.goto('/flows?view=flat')
  await page.getByLabel('Email', { exact: true }).fill('smoke@example.test')
  await page.getByLabel('Password', { exact: true }).fill('browser-smoke-password')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()

  const firstTag = 'a long tag for testing the single line'
  const taggedFlow = 'Tag layout with tags'
  const untaggedFlow = 'Tag layout without tags'
  for (const [name, tags] of [[taggedFlow, [firstTag, 'second tag', 'third tag']], [untaggedFlow, []]] as const) {
    await page.locator('input[type="file"]').setInputFiles({
      name: 'tag-layout.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify({
        name,
        nodes: [{ id: 'start', type: 'trigger.start', configJson: '{}' }],
        settings: { tags },
      })),
    })
    await expect(page.getByRole('textbox', { name: 'Flow name' })).toHaveValue(name)
    await page.goto('/flows?view=flat')
  }

  const taggedRow = page.getByRole('row').filter({ has: page.getByRole('link', { name: taggedFlow, exact: true }) })
  const untaggedRow = page.getByRole('row').filter({ has: page.getByRole('link', { name: untaggedFlow, exact: true }) })
  const tag = page.getByRole('button', { name: `Filter by tag ${firstTag}`, exact: true })
  const moreTags = page.getByRole('button', { name: `More tags for ${taggedFlow}` })
  const tagsHeader = page.getByRole('columnheader', { name: 'Tags', exact: true })

  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 900 })
    for (const view of ['flat', 'folders']) {
      await page.goto(`/flows?view=${view}&q=Tag+layout`)
      const tagsColumn = await tagsHeader.evaluate((header: HTMLTableCellElement) => header.cellIndex)
      const tagsCell = taggedRow.getByRole('cell').nth(tagsColumn)
      await expect(tagsCell.getByRole('button', { name: `Filter by tag ${firstTag}`, exact: true })).toBeVisible()
      await expect(tagsCell.getByRole('button', { name: `More tags for ${taggedFlow}` })).toHaveText('+1')
      const taggedHeight = await taggedRow.evaluate((row) => row.getBoundingClientRect().height)
      const untaggedHeight = await untaggedRow.evaluate((row) => row.getBoundingClientRect().height)
      // Collapsed table borders can differ by a fraction of a pixel.
      expect(Math.abs(taggedHeight - untaggedHeight)).toBeLessThan(2)
      if (view === 'flat') {
        const name = taggedRow.getByRole('link', { name: taggedFlow, exact: true })
        const folder = taggedRow.getByText('Unfiled', { exact: true })
        const nameCenter = await name.evaluate((el) => el.getBoundingClientRect().y + el.clientHeight / 2)
        const folderCenter = await folder.evaluate((el) => el.getBoundingClientRect().y + el.clientHeight / 2)
        expect(Math.abs(nameCenter - folderCenter)).toBeLessThan(2)
      }
    }
  }

  await tag.click()
  await expect(page.getByRole('button', { name: `Remove filter: ${firstTag}`, exact: true })).toBeVisible()
  await moreTags.click()
  await page.getByRole('menuitem', { name: 'third tag', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Remove filter: third tag', exact: true })).toBeVisible()
})
