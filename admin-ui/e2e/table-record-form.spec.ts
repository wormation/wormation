import { createClient } from '@connectrpc/connect'
import { expect, test, type Page } from '@playwright/test'

import { InternalColumnKind as Kind, InternalIndexMode as Mode, type InternalColumnSpec } from '../src/gen/wormation/v1/table_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { tableFixture } from './tables'
import { createTestTransport } from './transport'

const editRow = '**/wormation.v1.TableService/EditRow'
const listRows = '**/wormation.v1.TableService/ListRows'

function form(page: Page, title: string) {
  const dialog = page.getByRole('dialog', { name: title, exact: true })
  return {
    dialog,
    button: (name: string) => dialog.getByRole('button', { name, exact: true }),
    text: (name: string) => dialog.getByRole('textbox', { name, exact: true }),
    // The X in the corner has the same name.
    close: dialog.locator('form').getByRole('button', { name: 'Close', exact: true }),
    status: dialog.getByRole('status'),
  }
}

/** Counts the writes the form sends. */
function countWrites(page: Page) {
  const writes = { count: 0 }
  page.on('request', (request) => { if (request.url().endsWith('/EditRow')) writes.count++ })
  return writes
}

test('add records one after another with the keyboard and keep unique values', async ({ page, baseURL }) => {
  const { api, auth, tableId, id, button } = await tableFixture(page, baseURL, 'Record form add', [
    ['Name', Kind.TEXT], ['Mail', Kind.EMAIL],
  ], [{ Name: 'First', Mail: 'first@example.org' }])
  const { schema } = await api.getTable({ tableId }, auth)
  await api.editTable({
    tableId, revision: schema?.table?.revision,
    change: { case: 'setColumnIndex', value: { columnId: id('Mail'), mode: Mode.UNIQUE } },
  }, auth)
  const names = async () => (await api.listRows({ tableId }, auth)).rows.map((row) => row.valuesJson[id('Name')])
  await expect(page.getByRole('region', { name: / sheet$/ })).toBeVisible()
  await page.reload()
  const add = form(page, 'Add record')

  // Closing a blank or discarded form creates nothing.
  await expect(button('Add with form')).toBeEnabled()
  await button('Add with form').press('Enter')
  await expect(add.text('Name')).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(add.dialog).toHaveCount(0)
  await expect(button('Add with form')).toBeFocused()
  await page.keyboard.press('Enter')
  await page.keyboard.type('Discarded')
  await page.keyboard.press('Escape')
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).press('Enter')
  await expect(add.text('Name')).toHaveValue('Discarded')
  await add.close.press('Enter')
  await button('Discard').press('Enter')
  await expect(add.dialog).toHaveCount(0)
  expect(await names()).toEqual(['"First"'])

  // Three records without the mouse.
  await button('Add with form').press('Enter')
  for (const name of ['Second', 'Third', 'Fourth']) {
    await expect(add.text('Name')).toBeFocused()
    await expect(add.text('Name')).toHaveValue('')
    await page.keyboard.type(name)
    await page.keyboard.press('Tab') // Clear Mail is hidden while the field is empty.
    await expect(add.text('Mail')).toBeFocused()
    await page.keyboard.type(`${name}@example.org`)
    await add.button('Save and new').press('Enter')
    await expect(add.status).toHaveText('Saved')
  }
  expect(await names()).toEqual(['"First"', '"Second"', '"Third"', '"Fourth"'])

  // A duplicate stays at its field; the corrected record is created once.
  const writes = countWrites(page)
  await expect(add.text('Name')).toBeFocused()
  await page.keyboard.type('Fifth')
  await add.text('Mail').fill('FIRST@example.org')
  await add.text('Mail').press('ControlOrMeta+Enter')
  await expect(add.dialog.getByRole('alert')).toContainText('Mail:')
  await expect(add.text('Mail')).toBeFocused()
  await expect(add.text('Name')).toHaveValue('Fifth')
  await add.text('Mail').fill('fifth@example.org')
  await page.keyboard.press('ControlOrMeta+Enter')
  const edit = form(page, 'Edit record')
  await expect(edit.status).toHaveText('Saved')
  await expect(edit.button('Next')).toHaveCount(0)
  await edit.button('Save').click()
  await expect(edit.status).toHaveText('No changes to save')
  expect(writes.count).toBe(2)
  await edit.text('Name').fill('Fifth, edited')
  await edit.button('Save').click()
  await expect(edit.status).toHaveText('Saved')
  // Without changes, Save and new only opens the next form.
  await edit.button('Save and new').click()
  await expect(add.text('Name')).toBeFocused()
  expect(writes.count).toBe(3)
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(button('Edit Name')).toHaveText(['First', 'Second', 'Third', 'Fourth', 'Fifth, edited'])
})

test('store every column type and keep empty, empty text and null apart', async ({ page, baseURL }) => {
  test.setTimeout(60_000)
  const target = await tableFixture(page, baseURL, 'Record form target', [['Title', Kind.VARCHAR]], [{ Title: 'target' }])
  const { api, auth, button } = target
  let { schema } = await api.editTable({ change: { case: 'createName', value: 'Record form types' } }, auth)
  const tableId = schema?.table?.id ?? ''
  const options = [{ key: 'red', label: 'Red' }, { key: 'blue', label: 'Blue' }]
  type Settings = NonNullable<InternalColumnSpec['settings']>['presentation']
  // Column, typed text, stored value and optional settings.
  const typed: [string, Kind, string, string][] = [
    ['Long', Kind.TEXT, 'two words', '"two words"'], ['Whole', Kind.INT, '7', '7'],
    ['Large', Kind.BIGINT, '9007199254740993', '"9007199254740993"'], ['Fraction', Kind.FLOAT, '1.5', '1.5'],
    ['Day', Kind.DATE, '2026-12-24', '"2026-12-24"'], ['Local', Kind.DATETIME, '2026-12-24T10:15', '"2026-12-24T10:15:00"'],
    ['Zoned', Kind.TIMESTAMP, '2026-12-24T10:15:00Z', ''], ['Clock', Kind.TIME, '10:15', ''],
    ['Price', Kind.MONEY, '12.50', ''], ['Site', Kind.URL, 'https://example.org/a', '"https://example.org/a"'],
    ['Mail', Kind.EMAIL, 'a@example.org', '"a@example.org"'], ['Phone', Kind.PHONE, '+49 123', '"+49 123"'],
    ['Uuid', Kind.UUID, '01603e0b-9b6a-4b6a-a3ad-e01b551cecd8', '"01603e0b-9b6a-4b6a-a3ad-e01b551cecd8"'],
    ['External', Kind.EXTERNAL_ID, '00042', '"00042"'], ['Host', Kind.IP_ADDRESS, '2001:db8::1', '"2001:db8::1"'],
    ['Exact', Kind.DECIMAL, '3.25', ''], ['Percent', Kind.PERCENTAGE, '12.5', ''], ['Elapsed', Kind.DURATION, '90061005', '"90061005"'],
    ['Score', Kind.RATING, '4', '4'], ['Tint', Kind.COLOR, '#AABBCC', '"#AABBCC"'],
  ]
  const others: [string, Kind, Settings?][] = [
    ['Short', Kind.VARCHAR], ['Agreed', Kind.BOOLEAN], ['Done', Kind.BOOLEAN, { case: 'checkbox', value: {} as never }],
    ['One', Kind.SINGLE_SELECT, { case: 'singleSelect', value: { options } as never }],
    ['Many', Kind.MULTI_SELECT, { case: 'multiSelect', value: { options } as never }],
    ['Labels', Kind.TAGS], ['Data', Kind.JSON], ['Parent', Kind.LINK],
  ]
  for (const [name, kind, setting] of [...typed.map(([name, kind]): [string, Kind, Settings?] => [name, kind]), ...others]) {
    ({ schema } = await api.editTable({
      tableId, revision: schema?.table?.revision,
      change: { case: 'addColumn', value: {
        name, kind, ...(setting ? { settings: { presentation: setting } } : {}),
        ...(kind === Kind.LINK ? { targetTable: target.tableId, labelColumn: target.id('Title') } : {}),
      } },
    }, auth))
  }
  const ids = new Map(schema?.columns.map((column) => [column.spec?.name, column.id]))
  const stored = async () => (await api.listRows({ tableId }, auth)).rows
  const value = async (row: number, name: string) => (await stored())[row]?.valuesJson[ids.get(name) ?? '']
  await expect(page.getByRole('region', { name: / sheet$/ })).toBeVisible()
  await page.goto(`/tables/${tableId}`)

  // Every field untouched: one record with only empty cells.
  await button('Add with form').click()
  const add = form(page, 'Add record')
  await add.button('Save and new').click()
  await expect(add.status).toHaveText('Saved')
  expect((await stored())[0]?.valuesJson).toEqual({})

  await add.text('Short').fill('typed')
  for (const [name, , text] of typed) await add.dialog.getByLabel(name, { exact: true }).fill(text)
  await add.dialog.getByRole('combobox', { name: 'Agreed', exact: true }).click()
  await page.getByRole('option', { name: 'No', exact: true }).click()
  await add.dialog.getByRole('checkbox', { name: 'Done' }).click()
  await add.dialog.getByRole('combobox', { name: 'One', exact: true }).click()
  await page.getByRole('option', { name: 'Blue', exact: true }).click()
  await add.dialog.getByRole('combobox', { name: 'Many', exact: true }).selectOption('red')
  await add.text('Labels').fill('pending')
  await add.text('Data').click()
  await page.keyboard.insertText('null')
  await add.dialog.getByRole('group', { name: 'Parent' }).getByRole('button', { name: 'Select row' }).click()
  await page.getByRole('button', { name: 'Select target' }).click()

  // A tag that was typed but not added blocks saving.
  await add.button('Save').click()
  await expect(add.dialog.getByRole('alert')).toContainText('Press Enter or choose Add')
  await add.text('Labels').press('Enter')
  await add.button('Save').click()
  const edit = form(page, 'Edit record')
  await expect(edit.status).toHaveText('Saved')
  const record = (await stored())[1]
  expect(Object.keys(record?.valuesJson ?? {})).toHaveLength(schema?.columns.length ?? 0)
  for (const [name, , , expected] of typed) if (expected) expect(await value(1, name), name).toBe(expected)
  expect(await value(1, 'Agreed')).toBe('false')
  expect(await value(1, 'Done')).toBe('true')
  expect(await value(1, 'One')).toBe('"blue"')
  expect(await value(1, 'Many')).toBe('["red"]')
  expect(await value(1, 'Labels')).toBe('["pending"]')
  expect(await value(1, 'Data')).toBe('null')
  expect(await value(1, 'Parent')).toBe(JSON.stringify(target.rows[0]))

  // Clear stores an empty cell, deleting the text stores empty text.
  await edit.text('Short').fill('')
  await edit.button('Clear Long').click()
  await expect(edit.text('Long')).toBeFocused()
  await edit.button('Clear Whole').click()
  await edit.button('Save').click()
  await expect(edit.status).toHaveText('Saved')
  expect(await value(1, 'Short')).toBe('""')
  expect(await value(1, 'Long')).toBeUndefined()
  expect(await value(1, 'Whole')).toBeUndefined()
  await edit.close.click()
  await button('Open row 2 details').click()
  await expect(edit.button('Clear Short')).toBeVisible()
  await expect(edit.button('Clear Long')).toHaveCount(0)
  await expect(edit.text('Data')).toHaveText('null')
  // The pencil opens the same form as the row number.
  await edit.close.click()
  await button('Edit row 2 in form').press('Enter')
  await expect(edit.dialog).toContainText('Row 2 ·')
  // Nothing changed, so closing does not ask.
  await page.keyboard.press('Escape')
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  await expect(edit.dialog).toHaveCount(0)
  await expect(button('Edit row 2 in form')).toBeFocused()
})

test('browse a filtered and sorted table across pages', async ({ page, baseURL, browser }) => {
  test.setTimeout(90_000)
  const { auth, tableId, button } = await tableFixture(page, baseURL, 'Record form browse', [
    ['Name', Kind.TEXT], ['Order', Kind.INT], ['Data', Kind.JSON],
  ], Array.from({ length: 64 }, (_, index) => ({
    Name: `${index % 16 === 15 ? 'skip' : 'keep'} ${index}`, Order: 100 - index, Data: { a: index },
  })))
  await page.getByRole('combobox', { name: 'Rows per page' }).click()
  await page.getByRole('option', { name: '25 rows' }).click()
  await button('Filter Name').click()
  await page.getByRole('combobox', { name: 'Filter operator for Name' }).click()
  await page.getByRole('option', { name: 'Contains', exact: true }).click()
  await page.getByLabel('Filter value', { exact: true }).fill('keep')
  await button('Apply filter').click()
  await button('Sort Order').click()
  await expect(button('Edit Name').first()).toHaveText('keep 62')
  const expected = Array.from({ length: 64 }, (_, index) => 63 - index).filter((index) => index % 16 !== 15).map((index) => `keep ${index}`)
  expect(expected).toHaveLength(60)

  const writes = countWrites(page)
  await button('Open row 1 details').click()
  const edit = form(page, 'Edit record')
  const next = edit.button('Next')
  const previous = edit.button('Previous')
  await expect(edit.text('Name')).toBeFocused()
  await expect(previous).toBeDisabled()
  await next.focus()
  for (const [index, name] of expected.entries()) {
    await expect(edit.text('Name')).toHaveValue(name)
    await expect(edit.dialog).toContainText(`Row ${index + 1} ·`)
    if (index < expected.length - 1) await page.keyboard.press('Enter')
  }
  await expect(next).toBeDisabled()
  await expect(next).toBeFocused()
  await expect(page.getByText('10 rows on page 3')).toHaveCount(1)
  await previous.focus()
  for (const name of [...expected].reverse()) {
    await expect(edit.text('Name')).toHaveValue(name)
    if (name !== expected[0]) await page.keyboard.press('Enter')
  }
  await expect(previous).toBeDisabled()
  await expect(previous).toBeFocused()
  expect(writes.count).toBe(0)

  // Reformatted JSON is not a change; other edits ask first.
  await edit.text('Data').press('ControlOrMeta+a')
  await page.keyboard.insertText('{"a":62}')
  await next.click()
  await expect(edit.text('Name')).toHaveValue('keep 61')
  await edit.text('Name').fill('unsaved')
  await next.click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click()
  await expect(edit.text('Name')).toHaveValue('unsaved')
  await next.click()
  await button('Discard').click()
  await expect(edit.text('Name')).toHaveValue('keep 60')
  // Undo must not bring back the JSON of another record.
  await edit.text('Data').press('ControlOrMeta+z')
  await expect(edit.text('Data')).toContainText('60')
  expect(writes.count).toBe(0)

  // An edited record that leaves the filter keeps its place while browsing.
  await edit.text('Name').fill('gone')
  await edit.button('Save').click()
  await expect(edit.status).toHaveText('Saved')
  await next.click()
  await expect(edit.text('Name')).toHaveValue('keep 59')
  await previous.click()
  await expect(edit.text('Name')).toHaveValue('gone')
  // Go to the last record of the page, then across the shortened page and back.
  for (let step = 0; step < 22; step++) await next.click()
  await expect(edit.dialog).toContainText('Row 25 ·')
  const last = await edit.text('Name').inputValue()
  await next.click()
  await expect(edit.dialog).toContainText('Row 26 ·')
  await previous.click()
  await expect(edit.text('Name')).toHaveValue(last)
  await next.click()

  // A failed page keeps the record, and trying again works.
  await previous.click()
  await expect(edit.text('Name')).toHaveValue(last)
  await page.route(listRows, (route) => route.abort())
  while (!(await edit.dialog.getByRole('alert').count())) {
    await next.click()
    await expect(edit.status).toHaveText('')
  }
  await expect(edit.dialog.getByRole('alert')).toContainText('Choose Next to try again')
  const kept = await edit.text('Name').inputValue()
  await page.unroute(listRows)
  await next.click()
  await expect(edit.text('Name')).not.toHaveValue(kept)
  await expect(edit.dialog.getByRole('alert')).toHaveCount(0)
  await edit.close.click()
  await expect(edit.dialog).toHaveCount(0)
  await button('Previous').click()
  await expect(button('Edit Name').first()).toHaveText('keep 62')
  await expect(button('Edit Name').filter({ hasText: 'gone' })).toHaveCount(0)

  // Viewers browse the same records without any way to change them.
  const viewer = { email: 'form-viewer@example.test', password: 'form-viewer-password' }
  const team = createClient(TeamService, createTestTransport(baseURL ?? ''))
  const invitation = await team.invite({ email: viewer.email, role: 'viewer' }, auth)
  await team.redeemInvitation({ token: invitation.token, displayName: 'Viewer', password: viewer.password })
  const context = await browser.newContext({ baseURL: baseURL ?? '', viewport: { width: 375, height: 600 } })
  const reader = await context.newPage()
  await reader.goto(`/tables/${tableId}`)
  await reader.getByLabel('Email', { exact: true }).fill(viewer.email)
  await reader.getByLabel('Password', { exact: true }).fill(viewer.password)
  await reader.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(reader.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0)
  await reader.getByRole('button', { name: 'View row 1 in form', exact: true }).click()
  const view = form(reader, 'View record')
  await expect(view.dialog).toContainText('keep 0')
  await view.button('Next').click()
  await expect(view.dialog).toContainText('keep 1')
  await expect(view.text('Name')).toHaveCount(0)
  for (const name of ['Save', 'Save and new', 'Clear Name']) await expect(view.button(name)).toHaveCount(0)
  await expect(reader.getByRole('button', { name: 'Add with form', includeHidden: true })).toHaveCount(0)
  await context.close()
})

test('keep the input after conflicts, deleted records and lost connections', async ({ page, baseURL }) => {
  const { api, auth, tableId, id, rows, button } = await tableFixture(page, baseURL, 'Record form failures', [['Name', Kind.TEXT]], [
    { Name: 'one' }, { Name: 'two' }, { Name: 'three' },
  ])
  await button('Open row 1 details').click()
  const edit = form(page, 'Edit record')
  const alert = edit.dialog.getByRole('alert')
  await edit.text('Name').fill('mine')
  await api.editRow({ tableId, rowId: rows[0], revision: 1, change: { case: 'update', value: { valuesJson: { [id('Name')]: '"theirs"' } } } }, auth)
  await edit.button('Save').click()
  await expect(alert).toBeVisible()
  await expect(edit.text('Name')).toHaveValue('mine')
  await expect(edit.button('Save')).toBeDisabled()
  await edit.button('Reload row').click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click()
  await expect(edit.text('Name')).toHaveValue('mine')
  await edit.button('Reload row').click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Reload row' }).click()
  await expect(edit.text('Name')).toHaveValue('theirs')
  await edit.text('Name').fill('merged')
  await edit.button('Save').click()
  await expect(edit.status).toHaveText('Saved')

  // A deleted record blocks saving, but not browsing.
  await edit.button('Next').click()
  await expect(edit.text('Name')).toHaveValue('two')
  await api.editRow({ tableId, rowId: rows[1], revision: 1, change: { case: 'delete', value: true } }, auth)
  await edit.text('Name').fill('late')
  await edit.button('Save').click()
  await expect(alert).toContainText('unavailable')
  await expect(edit.text('Name')).toHaveValue('late')
  await expect(edit.button('Save')).toBeDisabled()
  await edit.button('Next').click()
  await button('Discard').click()
  await expect(edit.text('Name')).toHaveValue('three')
  await expect(alert).toHaveCount(0)
  await edit.close.click()
  await expect(button('Edit Name')).toHaveText(['merged', 'three'])

  // A lost connection may hide a saved record, so the form does not retry.
  await button('Add with form').click()
  const add = form(page, 'Add record')
  await add.text('Name').fill('four')
  const writes = countWrites(page)
  await page.route(editRow, (route) => route.abort())
  await add.button('Save').click()
  await expect(add.dialog.getByRole('alert')).toContainText('may have been saved')
  await expect(add.text('Name')).toHaveValue('four')
  expect(writes.count).toBe(1)
  await page.unroute(editRow)

  // A double click creates one record.
  await page.route(editRow, async (route) => { await new Promise((done) => setTimeout(done, 300)); await route.continue() })
  await add.button('Save and new').dblclick()
  await expect(add.status).toHaveText('Saved')
  await add.close.click()
  await expect(button('Edit Name')).toHaveText(['merged', 'three', 'four'])
})
