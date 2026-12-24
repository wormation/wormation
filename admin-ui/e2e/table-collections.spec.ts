import { Code, createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { InternalFilterOperator as Op, InternalIndexMode as Mode, TableService } from '../src/gen/wormation/v1/table_pb'
import { chooseColumnType, chooseIndex } from './columns'
import { createTestTransport } from './transport'

test('ordered selections, archived labels, tags and membership filters', async ({ page, baseURL }) => {
  test.setTimeout(60_000)
  const transport = createTestTransport(baseURL ?? '')
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const api = createClient(TableService, transport)
  const { schema } = await api.editTable({ change: { case: 'createName', value: 'Collections' } }, auth)
  const tableId = schema?.table?.id
  if (!tableId) throw new Error('Missing fixture')
  await api.editRow({ tableId, change: { case: 'create', value: {} } }, auth)
  await page.goto(`/tables/${tableId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  await button('Sign in').click()
  for (const [name, type] of [['Colors', 'Multi-select'], ['Labels', 'Tags']] as const) {
    await button('Add column').click()
    const dialog = page.getByRole('dialog', { name: 'Add column' })
    await dialog.getByLabel('Name', { exact: true }).fill(name)
    await chooseColumnType(dialog, type)
    if (type === 'Multi-select') {
      for (const [i, label] of ['Red', 'Blue'].entries()) {
        await button('Add option').click()
        await dialog.getByLabel(`Option ${i + 1} label`).fill(label)
      }
    }
    await button('Save').click()
    await expect(button(`Edit ${name}`)).toHaveText('')
  }
  const [colors, labels] = (await api.getTable({ tableId }, auth)).schema?.columns ?? []
  if (!colors || !labels) throw new Error('Missing columns')
  await button('Edit Colors').press('Enter')
  const select = page.getByRole('combobox', { name: 'Colors', exact: true })
  await select.selectOption('blue')
  await select.selectOption('red')
  await button('Save cell').click()
  await expect(button('Edit Colors')).toContainText('Blue')
  await button('Actions for Colors').click()
  await expect(page.getByRole('menuitem')).toHaveText(['Edit column', 'Delete column'])
  await page.getByRole('menuitem', { name: 'Edit column' }).click()
  await page.getByRole('combobox', { name: 'Index', exact: true }).click()
  await expect(page.getByRole('option', { name: 'Unique', exact: true })).toBeDisabled()
  await page.keyboard.press('Escape')
  await page.getByLabel('Option 1 label').fill('Crimson')
  await button('Archive option').first().click()
  await button('Save').click()
  await expect(button('Edit Colors')).toContainText('Crimson (Archived)')
  await expect(api.editRow({ tableId, change: { case: 'create', value: { valuesJson: { [colors.id]: '["red"]' } } } }, auth))
    .rejects.toMatchObject({ code: Code.InvalidArgument })
  await button('Edit Labels').click()
  const tag = page.getByRole('textbox', { name: 'Labels', exact: true })
  await tag.fill('Pending')
  await button('Save cell').click()
  await expect(tag).toHaveValue('Pending')
  await expect(page.getByRole('alert')).toContainText('Press Enter or choose Add')
  for (const value of [' a,b ', 'Second', 'Remove me']) {
    await tag.fill(value)
    await tag.press('Enter')
  }
  await button('Remove Remove me').press('Enter')
  await button('Save cell').click()
  await expect(button('Edit Labels')).toContainText('a,b')
  await button('Actions for Labels').click()
  await page.getByRole('menuitem', { name: 'Edit column' }).click()
  await chooseIndex(page.getByRole('dialog', { name: 'Edit column' }), 'Standard')
  await button('Save').click()
  await expect.poll(async () => (await api.getTable({ tableId }, auth)).schema?.columns[1]?.indexMode).toBe(Mode.STANDARD)
  const rows = await api.listRows({ tableId, filters: [{ columnId: labels.id, operator: Op.CONTAINS_ALL, valueJson: '["Second","a,b"]' }] }, auth)
  expect(rows.rows.map(row => row.valuesJson)).toEqual([{ [colors.id]: '["blue","red"]', [labels.id]: '["a,b","Second"]' }])
  await button('Filter Colors').click()
  await page.getByRole('combobox', { name: 'Filter operator for Colors' }).click()
  await page.getByRole('option', { name: 'Contains any', exact: true }).click()
  await page.getByRole('combobox', { name: 'Filter value' }).selectOption('red')
  await button('Apply filter').click()
  await button('Save as view').click()
  await page.getByLabel('View name').fill('Crimson only')
  await button('Save view').click()
  await expect(page.getByRole('combobox', { name: 'Table view' })).toContainText('Crimson only')
  await button('Edit Labels').click()
  await button('Clear selections for Labels').press('Enter')
  await button('Save cell').click()
  await expect(button('Edit Labels')).toHaveText('No selections')
  // The filtered grid ignores keys while it reloads after a save.
  await expect(button('Edit Labels')).toBeEnabled()
  await button('Edit Labels').press('Delete')
  await expect(button('Edit Labels')).toHaveText('')
})
