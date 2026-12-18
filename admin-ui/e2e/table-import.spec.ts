import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { InternalColumnKind, TableService } from '../src/gen/wormation/v1/table_pb'
import { createTestTransport } from './transport'

test('map, preview and append CSV rows across batches', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Missing test URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const api = createClient(TableService, transport)
  const created = await api.editTable({ change: { case: 'createName', value: 'CSV customers' } }, auth)
  const table = created.schema?.table
  if (!table) throw new Error('Missing table')
  await api.editTable({
    tableId: table.id, revision: table.revision,
    change: { case: 'addColumn', value: { name: 'Customer', kind: InternalColumnKind.TEXT } },
  }, auth)
  await page.goto(`/tables/${table.id}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'Import CSV' }).click()
  const dialog = page.getByRole('dialog')
  const rows = `\uFEFFCustomer,extra\r\n${Array.from({ length: 250 }, (_, i) => `"Customer, ${i}",x`).join('\r\n')}`
  const csv = rows + 'x'.repeat(10 * 1024 * 1024 - Buffer.byteLength(rows))
  await dialog.getByLabel('CSV file').setInputFiles({ name: 'input.csv', mimeType: 'text/csv', buffer: Buffer.from(csv) })
  await dialog.getByLabel('Destination for extra').selectOption('ignore')
  await dialog.getByRole('button', { name: 'Preview' }).click()
  await expect(dialog.getByText('First 10 converted rows', { exact: false })).toBeVisible()
  await dialog.getByLabel('Destination for Customer').selectOption('ignore')
  await expect(dialog.getByRole('button', { name: 'Preview' })).toBeDisabled()
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  expect((await api.listRows({ tableId: table.id }, auth)).rows).toHaveLength(0)
  await page.getByRole('button', { name: 'Import CSV' }).click()
  await dialog.getByLabel('CSV file').setInputFiles({ name: 'input.csv', mimeType: 'text/csv', buffer: Buffer.from(csv) })
  await dialog.getByLabel('Destination for extra').selectOption('ignore')
  await dialog.getByRole('button', { name: 'Preview' }).click()
  await dialog.getByRole('button', { name: 'Import 250 rows' }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByText('Customer, 0', { exact: true })).toBeVisible()
})

test('CSV preview and stored types agree for reordered headers and empty fields', async ({ baseURL }) => {
  if (!baseURL) throw new Error('Missing test URL')
  const transport = createTestTransport(baseURL)
  const { token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const api = createClient(TableService, transport)
  const created = await api.editTable({ change: { case: 'createName', value: 'Typed CSV' } }, auth)
  const table = created.schema?.table
  if (!table) throw new Error('Missing table')
  let revision = table.revision
  const columns = {
    Code: InternalColumnKind.TEXT,
    Count: InternalColumnKind.INT,
    Active: InternalColumnKind.BOOLEAN,
    Data: InternalColumnKind.JSON,
    Notes: InternalColumnKind.TEXT,
    Other: InternalColumnKind.TEXT,
  }
  for (const [name, kind] of Object.entries(columns)) {
    const updated = await api.editTable({ tableId: table.id, revision, change: { case: 'addColumn', value: { name, kind } } }, auth)
    if (!updated.schema?.table) throw new Error('Missing table revision')
    revision = updated.schema.table.revision
  }
  const csv = '\uFEFFActive,Count,Code,Data,Other,Notes,Extra\r\nfalse,0,0012,null,,"a,b\nc",unused'
  const source = { tableId: table.id, revision, csv }
  const { suggestions } = await api.previewTableImport({ source }, auth)
  const mapping = suggestions.map(id => id || 'ignore')
  const preview = await api.previewTableImport({ source: { ...source, mapping } }, auth)
  expect(preview.errors).toEqual([])
  expect(preview.samples[0]?.cells).toEqual(['false', '0', '"0012"', 'null', '', '"a,b\\nc"', ''])
  await api.importTableRows({ source: { ...source, mapping } }, auth)
  const { rows } = await api.listRows({ tableId: table.id }, auth)
  expect(rows).toHaveLength(1)
  expect(mapping.map(id => rows[0]?.valuesJson[id])).toEqual(['false', '0', '"0012"', 'null', undefined, '"a,b\\nc"', undefined])
})
