import { Code, createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { InternalColumnKind as Kind, InternalIndexMode as Mode, TableService } from '../src/gen/wormation/v1/table_pb'
import { chooseColumnType, chooseIndex } from './columns'
import { createTestTransport } from './transport'

test('contact cells, explicit actions and managed column indexes', async ({ page, baseURL }) => {
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const api = createClient(TableService, transport)
  const { schema } = await api.editTable({ change: { case: 'createName', value: 'Contact indexes' } }, auth)
  const tableId = schema?.table?.id
  if (!tableId) throw new Error('Missing fixture')
  const address = 'https://example.org/A%20B?p=1#here'
  const fields: [string, Kind, string][] = [
    ['Website', Kind.URL, address], ['Mailbox', Kind.EMAIL, 'X+tag@example.org'],
    ['Telephone', Kind.PHONE, '+49 (12) 03'], ['Account', Kind.EXTERNAL_ID, '00042'],
    ['Host', Kind.IP_ADDRESS, '2001:db8::1'], ['Identifier', Kind.UUID, '01603e0b-9b6a-4b6a-a3ad-e01b551cecd8'],
    ['Rate', Kind.PERCENTAGE, '-12.500000'], ['Elapsed', Kind.DURATION, '90061005'],
    ['Quantity', Kind.DECIMAL, '123456789012345678901234567890123456.78'],
  ]
  const expected: Record<string, string> = {}
  let revision = 1
  for (const [name, kind, value] of fields) {
    const result = await api.editTable({ tableId, revision, change: { case: 'addColumn', value: { name, kind,
      settings: kind === Kind.DECIMAL ? { presentation: { case: 'decimal', value: { precision: 38, scale: 2 } } } : undefined,
    } } }, auth)
    const column = result.schema?.columns.at(-1)
    if (!column) throw new Error('Missing column')
    expected[column.id] = JSON.stringify(value)
    expect(column.indexMode).toBe(Mode.NONE)
    revision++
  }
  const columnId = Object.keys(expected)[0]
  // An old client replaying the decimal column cannot populate its new oneof.
  const quantity = Object.keys(expected).at(-1)
  const replay = await api.editTable({ tableId, revision, change: { case: 'updateColumn', value: {
    id: quantity, name: 'Quantity', settings: {},
  } } }, auth)
  expect(replay.schema?.columns.at(-1)?.spec?.settings?.presentation)
    .toMatchObject({ case: 'decimal', value: { precision: 38, scale: 2 } })
  revision++
  for (const mode of [Mode.UNSPECIFIED, 999]) {
    await expect(api.editTable({ tableId, revision, change: { case: 'setColumnIndex', value: { columnId, mode } } }, auth))
      .rejects.toMatchObject({ code: Code.InvalidArgument })
  }
  await api.editRow({ tableId, change: { case: 'create', value: {} } }, auth)
  const requests: string[] = []
  await page.context().route('https://example.org/**', route => {
    requests.push(route.request().url())
    return route.fulfill({ body: 'fixture' })
  })
  await page.goto(`/tables/${tableId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.waitForURL(`**/tables/${tableId}`)
  for (const [name, kind, value] of fields) {
    const cell = page.getByRole('button', { name: `Edit ${name}`, exact: true })
    await cell.click()
    const editor = page.getByRole('textbox', { name, exact: true })
    if (kind === Kind.URL) {
      await expect(editor).toHaveAttribute('type', 'url')
      await editor.fill('https://secret@host')
      await editor.press('Enter')
      await expect(page.getByText(/no credentials/)).toBeVisible()
      await expect(editor).toHaveValue('https://secret@host')
    }
    await editor.fill(value)
    await editor.press('Enter')
    await expect(cell).toHaveText(kind === Kind.PERCENTAGE ? `${value}%` : kind === Kind.DURATION ? '25:01:01.005' : value)
  }
  const rows = await api.listRows({ tableId }, auth)
  expect(rows.rows[0]?.valuesJson).toEqual(expected)
  await page.getByRole('button', { name: 'Actions for Quantity' }).click()
  await page.getByRole('menuitem', { name: 'Edit column' }).click()
  await expect(page.getByLabel('Precision', { exact: true })).toBeDisabled()
  await expect(page.getByLabel('Scale', { exact: true })).toHaveValue('2')
  await page.reload()
  await page.getByRole('button', { name: 'Add column' }).click()
  const add = page.getByRole('dialog', { name: 'Add column' })
  await add.getByLabel('Name', { exact: true }).fill('Fraction')
  await chooseColumnType(add, 'Decimal')
  await expect(add.getByLabel('Precision')).toHaveValue('19')
  await add.getByLabel('Precision').fill('3')
  await add.getByLabel('Scale').fill('3')
  await add.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByText('Decimal (3, 3)', { exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Compose email' })).toHaveAttribute('href', 'mailto:X%2Btag@example.org')
  await expect(page.getByRole('link', { name: 'Call' })).toHaveAttribute('href', 'tel:+491203')
  const open = page.getByRole('link', { name: 'Open URL' })
  await expect(open).toHaveAttribute('rel', 'noopener noreferrer')
  await expect(open).toHaveAttribute('href', address)
  expect(requests).toEqual([])
  const popup = page.waitForEvent('popup')
  await open.press('Enter')
  const tab = await popup
  expect(await tab.evaluate(() => window.opener === null)).toBe(true)
  await tab.close()
  expect(requests).toHaveLength(1)
  const edit = page.getByRole('dialog', { name: 'Edit column' })
  const website = async () => (await api.getTable({ tableId }, auth)).schema?.columns[0]
  async function editWebsite() {
    await page.getByRole('button', { name: 'Actions for Website' }).click()
    await expect(page.getByRole('menuitem')).toHaveText(['Edit column', 'Delete column'])
    await page.getByRole('menuitem', { name: 'Edit column' }).click()
  }
  for (const [label, mode] of [['Standard', Mode.STANDARD], ['Unique', Mode.UNIQUE], ['None', Mode.NONE]] as const) {
    await editWebsite()
    await chooseIndex(edit, label)
    if (mode !== Mode.STANDARD) await expect(edit.getByRole('status')).toContainText(mode === Mode.UNIQUE ? 'Existing duplicates prevent this change.' : 'Duplicate values will be allowed again.')
    await edit.getByRole('button', { name: 'Save', exact: true }).click()
    await expect(edit).toHaveCount(0)
    expect((await website())?.indexMode).toBe(mode)
    await page.reload()
    await expect(open).toHaveAttribute('href', address)
  }
  // Cancel changes nothing. Duplicates keep both the draft and the saved column.
  await editWebsite()
  await chooseIndex(edit, 'Standard')
  await edit.getByRole('button', { name: 'Cancel', exact: true }).click()
  expect((await website())?.indexMode).toBe(Mode.NONE)
  await api.editRow({ tableId, change: { case: 'create', value: { valuesJson: { [columnId ?? '']: JSON.stringify(address) } } } }, auth)
  await editWebsite()
  await edit.getByLabel('Name', { exact: true }).fill('Homepage')
  await chooseIndex(edit, 'Unique')
  await edit.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(edit.getByRole('alert')).toContainText('Homepage')
  await expect(edit.getByLabel('Name', { exact: true })).toHaveValue('Homepage')
  await expect(edit.getByRole('combobox', { name: 'Index', exact: true })).toHaveText('Unique')
  expect(await website()).toMatchObject({ spec: { name: 'Website' }, indexMode: Mode.NONE })
  await edit.getByRole('button', { name: 'Cancel', exact: true }).click()

  // Add a unique column by keyboard.
  await page.getByRole('button', { name: 'Add column', exact: true }).click()
  await add.getByLabel('Name', { exact: true }).fill('SKU')
  await chooseColumnType(add, 'External ID')
  await add.getByRole('combobox', { name: 'Index', exact: true }).focus()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('option', { name: 'None', exact: true })).toBeFocused()
  await page.keyboard.press('End')
  await expect(page.getByRole('option', { name: 'Unique', exact: true })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(add.getByRole('combobox', { name: 'Index', exact: true })).toHaveText('Unique')
  await add.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(add).toHaveCount(0)
  const { schema: saved } = await api.getTable({ tableId }, auth)
  expect(saved?.columns.at(-1)).toMatchObject({ spec: { name: 'SKU', kind: Kind.EXTERNAL_ID }, indexMode: Mode.UNIQUE })
  // The separate mode belongs to column edits only, and unknown values are rejected.
  const current = saved?.table?.revision
  const unknownMode: number = 999
  for (const request of [
    { indexMode: Mode.UNIQUE, change: { case: 'renameName', value: 'Renamed' } },
    { indexMode: unknownMode, change: { case: 'addColumn', value: { name: 'Bad', kind: Kind.INT } } },
  ] as const) {
    await expect(api.editTable({ tableId, revision: current, ...request }, auth)).rejects.toMatchObject({ code: Code.InvalidArgument })
  }
  // Older clients omit the mode when they update a column.
  const { schema: kept } = await api.editTable({ tableId, revision: current, change: { case: 'updateColumn', value: { id: saved?.columns.at(-1)?.id, name: 'Item' } } }, auth)
  expect(kept?.columns.at(-1)).toMatchObject({ spec: { name: 'Item' }, indexMode: Mode.UNIQUE })
})
