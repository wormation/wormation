import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { InternalColumnKind as Kind, TableService } from '../src/gen/wormation/v1/table_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { createTestTransport } from './transport'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }

async function fixture(page: Page, baseURL: string | undefined, name: string, columns: [string, Kind][], rows: Record<string, unknown>[]) {
  const transport = createTestTransport(baseURL ?? '')
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const api = createClient(TableService, transport)
  let { schema } = await api.editTable({ change: { case: 'createName', value: name } }, auth)
  const tableId = schema?.table?.id
  if (!tableId) throw new Error('Missing fixture table')
  for (const [column, kind] of columns) {
    ({ schema } = await api.editTable({
      tableId, revision: schema?.table?.revision, change: { case: 'addColumn', value: { name: column, kind } },
    }, auth))
  }
  const ids = new Map(schema?.columns.map((column) => [column.spec?.name, column.id]))
  const id = (column: string) => ids.get(column) ?? ''
  const created = []
  for (const row of rows) {
    const valuesJson = Object.fromEntries(Object.entries(row).map(([key, value]) =>
      [id(key), typeof value === 'string' && value.startsWith('raw:') ? value.slice(4) : JSON.stringify(value)]))
    created.push((await api.editRow({ tableId, change: { case: 'create', value: { valuesJson } } }, auth)).row?.id ?? '')
  }
  await page.goto(`/tables/${tableId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const button = (label: string) => page.getByRole('button', { name: label, exact: true })
  return { api, auth, tableId, id, rows: created, button }
}

test('sort by header and dialog, keep edited rows in place and save views', async ({ page, baseURL }) => {
  test.setTimeout(60_000)
  const { button } = await fixture(page, baseURL, 'Sorting', [['Name', Kind.TEXT], ['Priority', Kind.INT], ['Data', Kind.JSON]], [
    { Name: 'banana', Priority: 2 }, { Name: 'Zebra', Priority: 1 }, { Name: 'Äpfel', Priority: 2 }, { Priority: 3 },
  ])
  const names = button('Edit Name')
  const header = page.getByRole('columnheader').filter({ hasText: 'Name' })
  await expect(names).toHaveText(['banana', 'Zebra', 'Äpfel', '—'])
  await expect(button('Sort Data')).toHaveCount(0)
  await button('Sort Name').press('Enter')
  await expect(names).toHaveText(['Äpfel', 'banana', 'Zebra', '—'])
  await expect(header).toHaveAttribute('aria-sort', 'ascending')
  await button('Sort Name').press('Enter')
  await expect(names).toHaveText(['Zebra', 'banana', 'Äpfel', '—'])
  await expect(header).toHaveAttribute('aria-sort', 'descending')
  await button('Sort Name').press('Enter')
  await expect(names).toHaveText(['banana', 'Zebra', 'Äpfel', '—'])
  await expect(header).toHaveAttribute('aria-sort', 'none')

  // Two levels using only the keyboard, then swap them.
  await button('Sort').press('Enter')
  const dialog = page.getByRole('dialog', { name: 'Sort rows' })
  const choose = async (label: string, option: string) => {
    await dialog.getByRole('combobox', { name: label, exact: true }).press('Enter')
    await page.getByRole('option', { name: option, exact: true }).press('Enter')
  }
  await dialog.getByRole('button', { name: 'Add column' }).press('Enter')
  await dialog.getByRole('button', { name: 'Add column' }).press('Enter')
  await expect(dialog.getByRole('button', { name: 'Add column' })).toBeDisabled()
  await choose('Sort 2 direction', 'Descending')
  await dialog.getByRole('button', { name: 'Move sort 2 up' }).press('Enter')
  await expect(dialog.getByRole('combobox', { name: 'Sort 1 column', exact: true })).toContainText('Priority')
  await dialog.getByRole('button', { name: 'Apply sort' }).press('Enter')
  await expect(dialog).toHaveCount(0)
  await expect(names).toHaveText(['—', 'Äpfel', 'banana', 'Zebra'])
  await expect(button('Sort Name')).toHaveAttribute('aria-description', 'Ascending, level 2 of 2')

  await button('Save as view').click()
  await page.getByLabel('View name').fill('By priority')
  await button('Save view').click()
  const view = page.getByRole('combobox', { name: 'Table view' })
  await expect(view).toContainText('By priority')
  await expect(button('Reset to saved view')).toHaveCount(0)
  await page.reload()
  await expect(names).toHaveText(['—', 'Äpfel', 'banana', 'Zebra'])
  await button('Clear sort').click()
  await expect(names).toHaveText(['banana', 'Zebra', 'Äpfel', '—'])
  await button('Reset to saved view').click()
  await expect(names).toHaveText(['—', 'Äpfel', 'banana', 'Zebra'])

  // A view keeps filters and sort together.
  await button('Filter Priority').click()
  await page.getByRole('combobox', { name: 'Filter operator for Priority' }).click()
  await page.getByRole('option', { name: 'Less than', exact: true }).click()
  await page.getByRole('spinbutton', { name: 'Filter value' }).fill('3')
  await button('Apply filter').click()
  await expect(names).toHaveText(['Äpfel', 'banana', 'Zebra'])
  await button('Save as view').click()
  await page.getByLabel('View name').fill('Low priority')
  await button('Save view').click()
  await expect(view).toContainText('Low priority')
  await page.reload()
  await expect(names).toHaveText(['Äpfel', 'banana', 'Zebra'])
  await view.click()
  await page.getByRole('option', { name: 'All rows', exact: true }).click()
  await expect(names).toHaveText(['banana', 'Zebra', 'Äpfel', '—'])
  await view.click()
  await page.getByRole('option', { name: 'By priority', exact: true }).click()
  await expect(names).toHaveText(['—', 'Äpfel', 'banana', 'Zebra'])

  // An edited row moves only after the edit sequence ends.
  await button('Edit Priority').nth(1).click()
  await page.getByRole('spinbutton', { name: 'Priority', exact: true }).fill('0')
  await page.keyboard.press('Tab')
  await expect(button('Save cell')).toBeVisible()
  await expect(button('Edit Priority')).toHaveText(['3', '0', '2', '1'])
  await page.keyboard.press('Escape')
  await expect(names).toHaveText(['—', 'banana', 'Zebra', 'Äpfel'])
  await button('New row').click()
  await page.getByRole('textbox', { name: 'Name', exact: true }).fill('Last')
  await page.keyboard.press('Tab')
  await page.getByRole('spinbutton', { name: 'Priority', exact: true }).fill('9')
  await expect(names.first()).toHaveText('—')
  await button('Save cell').click()
  await expect(names.first()).toHaveText('Last')

  // A failed request keeps the rows and the sort.
  await page.route('**/wormation.v1.TableService/ListRows', (route) => route.abort())
  await button('Sort Name').click()
  await expect(page.getByText('Could not sort the rows').first()).toBeVisible()
  await expect(names.first()).toHaveText('Last')
  await expect(button('Sort Name')).toHaveAttribute('aria-description', 'Ascending, level 2 of 2')
  await page.unroute('**/wormation.v1.TableService/ListRows')

  // Deleting a sort column keeps the view usable.
  await button('Actions for Priority').click()
  await page.getByRole('menuitem', { name: 'Delete column' }).click()
  await page.getByRole('dialog').or(page.getByRole('alertdialog')).getByRole('button', { name: 'Delete', exact: true }).click()
  await expect(page.getByText('A column used for sorting was deleted.')).toBeVisible()
  await expect(names).toHaveText(['Äpfel', 'banana', 'Last', 'Zebra', '—'])
  await page.reload()
  await expect(page.getByText('A column used for sorting was deleted.')).toBeVisible()
  await expect(names).toHaveText(['Äpfel', 'banana', 'Last', 'Zebra', '—'])
})

test('edit JSON and long text in a dialog', async ({ page, browser, baseURL }) => {
  test.setTimeout(60_000)
  const { api, auth, tableId, id, rows, button } = await fixture(page, baseURL, 'Long values', [['Data', Kind.JSON], ['Notes', Kind.TEXT]], [
    { Data: 'raw:{"name":"Ada","n":12.5,"ok":true,"none":null}', Notes: 'First line' },
  ])
  const row = rows[0] ?? ''
  const stored = async (column: string) => (await api.getRow({ tableId, rowId: row }, auth)).row?.valuesJson[id(column)]
  const overwrite = async (column: string, value: string) => {
    const { row: current } = await api.getRow({ tableId, rowId: row }, auth)
    await api.editRow({
      tableId, rowId: row, revision: current?.revision,
      change: { case: 'update', value: { valuesJson: { [id(column)]: value } } },
    }, auth)
  }
  let writes = 0
  page.on('request', (request) => { if (request.url().endsWith('/EditRow')) writes++ })
  const dialog = page.getByRole('dialog', { name: 'Edit Data', exact: true })
  const editor = dialog.getByRole('textbox', { name: 'Data', exact: true })
  const save = dialog.getByRole('button', { name: 'Save', exact: true })
  const replace = async (text: string) => {
    await editor.press('ControlOrMeta+a')
    await page.keyboard.insertText(text)
  }

  // Open from the grid, see indented and highlighted JSON, close without a write.
  await button('Edit Data').press('Shift+F2')
  await expect(editor).toBeFocused()
  await expect(dialog.locator('.cm-line')).toHaveCount(6)
  const palette = () => dialog.locator('.cm-line span').evaluateAll((spans) => [...new Set(spans.map((span) => getComputedStyle(span).color))])
  const light = await palette()
  expect(light.length).toBeGreaterThanOrEqual(4)
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect.poll(palette).not.toEqual(light)
  expect((await palette()).length).toBeGreaterThanOrEqual(4)
  await page.emulateMedia({ colorScheme: 'light' })
  await expect.poll(palette).toEqual(light)
  // Custom color schemes set tokens through this attribute.
  await page.addStyleTag({ content: ":root[data-scheme='custom-e2e'] { --info: rgb(1, 2, 3) }" })
  await page.evaluate(() => { document.documentElement.dataset.scheme = 'custom-e2e' })
  await expect.poll(palette).toContain('rgb(1, 2, 3)')
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await expect(button('Edit Data')).toBeFocused()
  await button('Edit Data').press('Shift+F2')
  await save.click()
  await expect(dialog).toHaveCount(0)
  expect(writes).toBe(0)

  // Carry an unsaved invalid draft over from the inline editor.
  await button('Edit Data').click()
  await page.getByRole('textbox', { name: 'Data', exact: true }).fill('{"broken": }')
  await button('Open editor').click()
  await expect(editor).toContainText('{"broken": }')
  await save.click()
  await expect(dialog.getByRole('alert')).toBeVisible()
  await expect(dialog.locator('.cm-lint-marker-error')).toBeVisible()
  expect(writes).toBe(0)
  await replace('{"big":9007199254740993,"d":1.00,"s":"a\\"b"}')
  await dialog.getByRole('button', { name: 'Format' }).click()
  await expect(dialog.locator('.cm-line')).toHaveText(['{', '  "big": 9007199254740993,', '  "d": 1.00,', '  "s": "a\\"b"', '}'])

  // Closing with changes asks first.
  await editor.press('Escape')
  await page.getByRole('button', { name: 'Cancel', exact: true }).last().click()
  await expect(editor).toBeVisible()
  await editor.press('ControlOrMeta+f')
  await expect(dialog.locator('.cm-search')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(dialog.locator('.cm-search')).toHaveCount(0)
  await expect(editor).toBeVisible()
  await editor.press('ControlOrMeta+Enter')
  await expect(dialog).toHaveCount(0)
  await expect(button('Edit Data')).toBeFocused()
  expect(JSON.parse(await stored('Data') ?? '')).toMatchObject({ s: 'a"b', d: 1 })
  expect(writes).toBe(1)

  // JSON null is a value; Clear cell empties the cell.
  await button('Edit Data').press('Shift+F2')
  await replace('null')
  await save.click()
  await expect(dialog).toHaveCount(0)
  expect(await stored('Data')).toBe('null')
  await button('Edit Data').press('Shift+F2')
  await dialog.getByRole('button', { name: 'Clear cell' }).click()
  await expect(dialog).toHaveCount(0)
  expect(await stored('Data')).toBeUndefined()

  // A conflict keeps the draft until the user agrees to reload.
  const notes = page.getByRole('dialog', { name: 'Edit Notes', exact: true })
  const text = notes.getByRole('textbox', { name: 'Notes', exact: true })
  await button('Edit Notes').press('Shift+F2')
  await text.press('ControlOrMeta+a')
  await page.keyboard.insertText('Mine\nsecond line')
  await overwrite('Notes', '"Theirs"')
  await notes.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(notes.getByRole('alert')).toBeVisible()
  await expect(text).toContainText('second line')
  await notes.getByRole('button', { name: 'Reload row' }).click()
  await page.getByRole('button', { name: 'Reload row', exact: true }).last().click()
  await expect(text).toHaveText('Theirs')
  const long = 'x'.repeat(60 * 1024)
  await text.press('ControlOrMeta+a')
  await page.keyboard.insertText(long)
  await notes.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(notes).toHaveCount(0)
  expect(await stored('Notes')).toBe(JSON.stringify(long))
  await button('Edit Notes').press('Shift+F2')
  await text.press('ControlOrMeta+a')
  await page.keyboard.insertText('y'.repeat(70 * 1024))
  await notes.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(notes.getByRole('alert')).toContainText('64 KiB')
  await notes.getByRole('button', { name: 'Cancel', exact: true }).click()
  await page.getByRole('button', { name: 'Discard', exact: true }).click()
  await expect(notes).toHaveCount(0)

  // The row form highlights JSON too.
  await overwrite('Data', '{"a":1}')
  await button('Refresh table').click()
  await expect(button('Edit Data')).toContainText('"a"')
  await button('Open row 1 details').click()
  const form = page.getByRole('dialog', { name: 'Edit row' })
  await expect(form.locator('.cm-line')).toHaveCount(3)
  await form.getByRole('textbox', { name: 'Data', exact: true }).press('ControlOrMeta+a')
  await page.keyboard.insertText('{"a":2}')
  await form.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(form).toHaveCount(0)
  expect(await stored('Data')).toBe('{"a":2}')

  // Viewers can sort and read complete JSON, but cannot edit or save a view.
  const viewer = { email: 'sorting-viewer@example.test', password: 'sorting-viewer-password' }
  const team = createClient(TeamService, createTestTransport(baseURL ?? ''))
  const invitation = await team.invite({ email: viewer.email, role: 'viewer' }, auth)
  await team.redeemInvitation({ token: invitation.token, displayName: 'Viewer', password: viewer.password })
  const context = await browser.newContext({ baseURL: baseURL ?? '' })
  const reader = await context.newPage()
  const readerButton = (label: string) => reader.getByRole('button', { name: label, exact: true })
  await reader.goto(`/tables/${tableId}`)
  await reader.getByLabel('Email', { exact: true }).fill(viewer.email)
  await reader.getByLabel('Password', { exact: true }).fill(viewer.password)
  await readerButton('Sign in').click()
  await readerButton('Sort Notes').click()
  await expect(readerButton('Clear sort')).toBeVisible()
  await expect(readerButton('Save as view')).toHaveCount(0)
  await readerButton('Open row 1 details').click()
  const details = reader.getByRole('dialog', { name: 'View row' })
  await expect(details.locator('.cm-line')).toHaveCount(3)
  await expect(details.getByRole('textbox', { name: 'Data', exact: true })).toHaveAttribute('aria-readonly', 'true')
  await expect(details.locator('.cm-content')).toHaveAttribute('contenteditable', 'false')
  await context.close()
})
