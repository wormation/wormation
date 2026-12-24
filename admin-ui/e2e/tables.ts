import { createClient } from '@connectrpc/connect'
import type { Page } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { InternalColumnKind as Kind, TableService } from '../src/gen/wormation/v1/table_pb'
import { createTestTransport } from './transport'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }

/** Creates a table with rows, then signs in and opens it. */
export async function tableFixture(page: Page, baseURL: string | undefined, name: string, columns: [string, Kind][], rows: Record<string, unknown>[]) {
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
