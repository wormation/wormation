import { readFile } from 'node:fs/promises'
import { Code, createClient } from '@connectrpc/connect'
import { expect } from '@playwright/test'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import {
  InternalColumnKind as Kind, InternalFilterCombinator as Group, InternalFilterOperator as Op,
  InternalSortDirection as Direction, TableExportScope as Scope,
} from '../src/gen/wormation/v1/table_pb'
import { test } from './csv-table'

test('a viewer downloads all matches from page two or the entire table without changing the saved view', async ({ page, csvTable, request }) => {
  const { accounts, api: tables, auth, transport } = csvTable
  const team = createClient(TeamService, transport)
  const password = 'browser-smoke-password'
  const table = await csvTable.create('Export tickets', 'Exports')
  const tableId = table.id
  let schema = (await tables.getTable({ tableId }, auth)).schema
  for (const [name, kind] of [['Priority', Kind.INT], ['Queue', Kind.TEXT], ['Rank', Kind.INT], ['Title', Kind.TEXT]] as const) {
    schema = (await tables.editTable({ tableId, revision: schema?.table?.revision,
      change: { case: 'addColumn', value: { name, kind } } }, auth)).schema
  }
  const [priority, queue, rank] = schema?.columns ?? []
  if (!schema?.table || !priority || !queue || !rank) throw new Error('Missing columns')
  const revision = schema.table.revision
  const records = Array.from({ length: 71 }, (_, i) => ({
    priority: i % 3, queue: i % 10 === 0 ? 'done' : (i % 2 ? 'open' : 'review'),
    rank: i % 5 === 0 ? undefined : i % 4, title: `=item${i}` + (i === 17 ? 'ü'.repeat(6000) : ''),
  }))
  const header = schema.columns.map(c => c.key)
  const lines = records.map(r => [r.priority, r.queue, r.rank, r.title].join(','))
  await tables.importTableRows({ source: {
    tableId, revision, csv: [header.join(','), ...lines].join('\n'), mapping: schema.columns.map(c => c.id),
  } }, auth)
  const { view } = await tables.createFilterView({
    tableId, name: 'Active',
    filterGroup: { combinator: Group.AND, children: [
      { clause: { case: 'condition', value: { columnId: priority.id, operator: Op.NOT_EMPTY } } },
      { clause: { case: 'group', value: { combinator: Group.OR, children: [
        { clause: { case: 'condition', value: { columnId: queue.id, operator: Op.EQUAL, valueJson: '"open"' } } },
        { clause: { case: 'condition', value: { columnId: queue.id, operator: Op.EQUAL, valueJson: '"review"' } } },
      ] } } },
    ] },
    sort: [priority, queue].map(column => ({ columnId: column.id, direction: Direction.ASCENDING })),
  }, auth)
  if (!view) throw new Error('Missing view')
  const email = 'csv-viewer@example.test'
  const invite = await team.invite({ email, role: 'viewer' }, auth)
  await team.redeemInvitation({ token: invite.token, displayName: 'CSV viewer', password })
  await page.addInitScript(() => Object.defineProperty(window, 'showSaveFilePicker', { value: undefined }))
  await page.goto(`/tables/${tableId}?view=${view.id}`)
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.getByText('2 sorts', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Import CSV' })).toHaveCount(0)
  await page.getByRole('button', { name: 'Sort', exact: true }).click()
  const sort = page.getByRole('dialog', { name: 'Sort rows' })
  await sort.getByRole('button', { name: /Add/ }).click()
  await sort.getByRole('button', { name: /Apply/ }).click()
  await expect(page.getByText('3 sorts', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Next', exact: true }).click()
  const pageTwo = page.getByText('13 rows on page 2')
  await expect(pageTwo).toBeVisible()
  const open = page.getByRole('button', { name: 'Export CSV', exact: true })
  const dialog = page.getByRole('dialog', { name: 'Export CSV' })
  const state = () => Promise.all([
    tables.getTable({ tableId }, auth), tables.listFilterViews({ tableId }, auth), tables.listRows({ tableId, limit: 100 }, auth),
  ])
  const before = await state()
  for (const entire of [false, true]) {
    await open.click()
    await expect(dialog.getByText('Exports › Export tickets')).toBeVisible()
    await expect(dialog.getByRole('radio', { name: /Current view/ })).toBeChecked()
    if (entire) {
      await dialog.getByRole('radio', { name: /Entire table/ }).check()
      await dialog.getByLabel('Protect spreadsheet formulas').uncheck()
    } else await dialog.getByLabel('Delimiter').selectOption(';')
    const pending = page.waitForEvent('download')
    await dialog.getByRole('button', { name: 'Download CSV' }).click()
    const file = await pending
    expect(file.suggestedFilename()).toBe('Export tickets.csv')
    const selected = records.filter(r => r.queue !== 'done').sort((a, b) => a.priority - b.priority
      || a.queue.localeCompare(b.queue) || (a.rank ?? 100) - (b.rank ?? 100))
    const expected = entire ? [header.join(','), ...lines] : [header.join(';'),
      ...selected.map(r => [r.priority, r.queue, r.rank, `'${r.title}`].join(';'))]
    const csv = await readFile(await file.path(), 'utf8')
    expect(csv).toBe(expected.join('\r\n') + '\r\n')
    await expect(pageTwo).toBeVisible()
    await expect(page.getByRole('button', { name: 'Reset to saved view' })).toBeVisible()
    if (entire) {
      const grant = await accounts.issueApiToken({ name: 'Compare CSV downloads', scopes: ['tables:read'] }, auth)
      try {
        const headers = { Authorization: `Bearer ${grant.token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' }
        let cursor: string | undefined
        let joined = ''
        let count = 0
        let split = false
        do {
          const args = { table_id: tableId, revision, scope: 'entire_table', raw_text: true, cursor }
          const response = await request.post('/mcp', {
            headers, data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'export_internal_table_rows', arguments: args } },
          })
          const body: unknown = await response.json()
          if (!body || typeof body !== 'object' || !('result' in body) || !body.result
            || typeof body.result !== 'object' || !('structuredContent' in body.result)) throw new Error('Missing MCP result')
          const part = body.result.structuredContent
          if (!part || typeof part !== 'object' || !('next_cursor' in part)) throw new Error('Missing CSV continuation')
          if ('csv' in part && typeof part.csv === 'string') joined += part.csv
          if ('count' in part && typeof part.count === 'number') count += part.count
          cursor = typeof part.next_cursor === 'string' ? part.next_cursor : undefined
          split ||= !!cursor?.startsWith('part.')
        } while (cursor)
        expect(split).toBe(true)
        expect(count).toBe(records.length)
        expect(joined).toBe(csv)
      } finally {
        await accounts.revokeApiToken({ id: grant.metadata?.id }, auth)
      }
    }
  }
  const invalid = async (version: number, scope: Scope) => {
    for await (const part of tables.exportTableRows({ tableId, revision: version, scope }, auth)) {
      throw new Error(`Unexpected export: ${part.rows} rows`)
    }
  }
  await expect(invalid(revision - 1, Scope.ENTIRE_TABLE)).rejects.toMatchObject({ code: Code.FailedPrecondition })
  await expect(invalid(revision, Scope.UNSPECIFIED)).rejects.toMatchObject({ code: Code.InvalidArgument })
  expect(await state()).toEqual(before)
})

test('CSV export requires columns and includes rows beyond the grid byte limit', async ({ page, csvTable }) => {
  const { api: tables, auth, account } = csvTable
  const table = await csvTable.create('Long messages')
  const tableId = table.id
  await page.addInitScript(() => Object.defineProperty(window, 'showSaveFilePicker', { value: undefined }))
  await page.goto(`/tables/${tableId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const open = page.getByRole('button', { name: 'Export CSV', exact: true })
  await expect(open).toBeDisabled()
  await expect(open).toHaveAttribute('title', /Add a column/)
  const { schema } = await tables.editTable({ tableId, revision: table.revision,
    change: { case: 'addColumn', value: { name: 'Message', kind: Kind.TEXT } } }, auth)
  const column = schema?.columns[0]
  if (!column || !schema?.table) throw new Error('Missing column')
  const download = async () => {
    await open.click()
    const pending = page.waitForEvent('download')
    await page.getByRole('button', { name: 'Download CSV' }).click()
    return readFile(await (await pending).path(), 'utf8')
  }
  await page.reload()
  expect(await download()).toBe(`${column.key}\r\n`)
  const lines = Array.from({ length: 30 }, (_, i) => `${i}:${'x'.repeat(40_000)}`)
  const csv = [column.key, ...lines, ''].join('\r\n')
  await tables.importTableRows({ source: { tableId, revision: schema.table.revision, csv, mapping: [column.id] } }, auth)
  await page.reload()
  await page.getByRole('button', { name: 'Next', exact: true }).click()
  await expect(page.getByText(/\d+ rows? on page 2/)).toBeVisible()
  expect(await download()).toBe(csv)
})
