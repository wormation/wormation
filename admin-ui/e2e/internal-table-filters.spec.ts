import { Code, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { InternalColumnKind, InternalFilterCombinator, TableService } from '../src/gen/wormation/v1/table_pb'

test('build, save and execute nested filters in the Internal Table node', async ({ page, baseURL }) => {
  test.setTimeout(75_000)
  if (!baseURL) throw new Error('The table filter fixture requires a Playwright base URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const tables = createClient(TableService, transport)
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const created = await tables.editTable({ change: { case: 'createName', value: 'Filter builder requests' } }, auth)
  const tableId = created.schema?.table?.id
  if (!tableId) throw new Error('Expected the new table')
  const statusSchema = await tables.editTable({
    tableId, revision: created.schema?.table?.revision,
    change: { case: 'addColumn', value: { name: 'Status', kind: InternalColumnKind.VARCHAR, length: 255 } },
  }, auth)
  const fullSchema = await tables.editTable({
    tableId, revision: statusSchema.schema?.table?.revision,
    change: { case: 'addColumn', value: { name: 'Priority', kind: InternalColumnKind.INT } },
  }, auth)
  const [status, priority] = fullSchema.schema?.columns ?? []
  if (!status || !priority) throw new Error('Expected both filter columns')
  const rowIds = []
  for (const [label, number] of [['Open incident', 4], ['Needs review', 3], ['Open low', 1], ['Closed', 6]]) {
    const { row } = await tables.editRow({
      tableId,
      change: { case: 'create', value: { valuesJson: { [status.id]: JSON.stringify(label), [priority.id]: JSON.stringify(number) } } },
    }, auth)
    if (!row) throw new Error('Expected the new row')
    rowIds.push(row.id)
  }

  await page.goto('/flows')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await page.getByRole('button', { name: 'New flow', exact: true }).click()
  await page.getByRole('button', { name: 'Add a node after Start', exact: true }).click()
  await page.getByRole('combobox', { name: 'Search nodes' }).fill('Internal Table')
  await page.getByRole('option').filter({ has: page.getByText('Internal Table', { exact: true }) }).click()
  await page.getByRole('textbox', { name: 'Flow name' }).fill('Grouped filter demo')

  async function choose(label: string, value: string) {
    await page.getByRole('combobox', { name: label, exact: true }).click()
    await page.getByRole('option', { name: value, exact: true }).click()
  }
  await choose('Internal table', 'Filter builder requests')
  const pagination = page.getByRole('switch', { name: 'Paginate results' })
  if (process.env.E2E_VERSIONED === '1') {
    await expect(pagination).not.toBeChecked()
    await pagination.click()
    await expect(page.getByLabel('Page cursor or expression')).toBeVisible()
    await pagination.click()
    await expect(pagination).not.toBeChecked()
  } else if (process.env.E2E_VERSIONED === '0') {
    await expect(pagination).toBeChecked()
    await expect(pagination).toBeDisabled()
  }
  const filters = page.getByRole('group', { name: 'Row filters', exact: true })
  await expect(filters.getByText('Without conditions, all rows match.')).toBeVisible()
  await filters.getByRole('button', { name: 'Add condition', exact: true }).press('Enter')
  await expect(filters.getByText('Choose a column.', { exact: true })).toBeVisible()
  await choose('Condition 1 field', 'Priority')
  await choose('Condition 1 operator', 'Greater than')
  await page.getByLabel('Condition 1 value', { exact: true }).fill('2')

  await filters.getByRole('button', { name: 'Add group', exact: true }).click()
  const group = page.getByRole('group', { name: 'Filter group 2', exact: true })
  await group.getByText('Any (OR)', { exact: true }).press('Enter')
  await group.getByRole('button', { name: 'Add condition', exact: true }).click()
  await choose('Condition 2.1 field', 'Status')
  await choose('Condition 2.1 operator', 'Starts with')
  await page.getByLabel('Condition 2.1 value uses an expression', { exact: true }).check()
  await page.getByLabel('Condition 2.1 value', { exact: true }).fill('{{ $json.prefix }}')
  await group.getByRole('button', { name: 'Add condition', exact: true }).click()
  await choose('Condition 2.2 field', 'Status')
  await choose('Condition 2.2 operator', 'Ends with')
  await page.getByLabel('Condition 2.2 value', { exact: true }).fill('review')

  const tile = page.getByRole('region', { name: 'Flow canvas' }).locator('.rm-node')
    .filter({ has: page.getByText('Internal Table', { exact: true }) }).locator('.node-tile')
  const succeeded = page.getByTestId('status').filter({ hasText: 'succeeded' }).first()
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  const savedUrl = page.url()
  const flowId = new URL(savedUrl).pathname.split('/').at(-1)
  if (!flowId) throw new Error('Expected the saved flow ID')
  await page.reload()
  await tile.dblclick()
  await expect(page.getByRole('combobox', { name: 'Internal table', exact: true })).toContainText('Filter builder requests')
  await expect(page.getByLabel('Condition 2.1 value', { exact: true })).toHaveValue('{{ $json.prefix }}')
  await expect(page.getByLabel('Condition 2.2 value', { exact: true })).toHaveValue('review')

  await page.getByRole('button', { name: 'Run input', exact: true }).click()
  const input = page.getByRole('dialog', { name: 'Run input' })
  await input.getByLabel('Run input JSON').fill('{"prefix":"OPEN"}')
  await input.getByRole('button', { name: 'Execute', exact: true }).click()
  await expect(succeeded).toBeVisible()
  await page.getByRole('tab', { name: 'Output', exact: true }).click()
  const output = page.getByRole('tabpanel', { name: 'Output', exact: true })
  for (const id of rowIds.slice(0, 2)) await expect(output.getByRole('cell', { name: id, exact: true })).toBeVisible()
  for (const id of rowIds.slice(2)) await expect(output.getByRole('cell', { name: id, exact: true })).toHaveCount(0)

  if (process.env.E2E_VERSIONED !== '0') {
    await page.reload()
    await tile.dblclick()
    await choose('Internal table operation', 'Row Exists')
    await expect(pagination).toHaveCount(0)
    await expect(page.getByLabel('Condition 2.1 value', { exact: true })).toHaveValue('{{ $json.prefix }}')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
    await page.reload()
    await tile.dblclick()
    await expect(page.getByRole('combobox', { name: 'Internal table operation' })).toContainText('Row Exists')
    await page.getByRole('button', { name: 'Run input', exact: true }).click()
    await input.getByLabel('Run input JSON').fill('[{"prefix":"OPEN","order":"A"},{"prefix":"Closed","order":"B"}]')
    await input.getByRole('button', { name: 'Execute', exact: true }).click()
    await expect(succeeded).toBeVisible()
    await page.reload()
    await tile.dblclick()
    await choose('Internal table operation', 'Select Rows')
    await expect(page.getByLabel('Condition 2.2 value', { exact: true })).toHaveValue('review')
    await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  }

  const legacy = await flows.saveFlow({
    flow: {
      name: 'Legacy flat filters',
      nodes: [
        { id: 'start', type: 'trigger.start', configJson: '{}', x: 0, y: 0 },
        { id: 'list', type: 'core.internal_table', x: 270, y: 0, configJson: JSON.stringify({
          tableId,
          filters: [
            { column: status.id, operator: 'contains', value: 'open' },
            { column: priority.id, operator: 'greater', value: 2 },
          ],
        }) },
      ],
      edges: [{ from: 'start', to: 'list' }],
    },
  }, auth)
  if (!legacy.flow) throw new Error('Expected the saved legacy flow')
  await page.goto(`/flows/${legacy.flow.id}`)
  await tile.dblclick()
  await expect(page.getByLabel('Condition 1 value', { exact: true })).toHaveValue('open')
  await expect(page.getByRole('button', { name: 'Save draft*', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Execute', exact: true }).click()
  await expect(succeeded).toBeVisible()
  await page.getByRole('tab', { name: 'Output', exact: true }).click()
  await expect(output.getByRole('cell', { name: rowIds[0], exact: true })).toBeVisible()
  for (const id of rowIds.slice(1)) await expect(output.getByRole('cell', { name: id, exact: true })).toHaveCount(0)

  await tables.editTable({
    tableId, revision: fullSchema.schema?.table?.revision,
    change: { case: 'deleteColumnId', value: priority.id },
  }, auth)
  await page.goto(savedUrl)
  await tile.dblclick()
  await expect(filters.getByText('This column no longer exists.', { exact: false })).toBeVisible()
  await expect(runs.startRun({ flowId, inputJson: '{"prefix":"open"}' }, auth))
    .rejects.toMatchObject({ code: Code.InvalidArgument, message: expect.stringContaining('filters.1') })
  await filters.getByRole('button', { name: 'Remove condition 1', exact: true }).click()
  await expect(filters.getByText('This column no longer exists.', { exact: false })).toHaveCount(0)
  await page.getByRole('button', { name: 'Run input', exact: true }).click()
  await input.getByLabel('Run input JSON').fill('{"prefix":"open"}')
  await input.getByRole('button', { name: 'Execute', exact: true }).click()
  await expect(succeeded).toBeVisible()
})

test('apply and save grouped grid filters without changing rows on cancel or error', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Expected the browser stack URL')
  const transport = createTestTransport(baseURL)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const accounts = createClient(AuthService, transport)
  const { token } = await accounts.login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const tables = createClient(TableService, transport)
  const created = await tables.editTable({ change: { case: 'createName', value: 'Grouped table view fixture' } }, auth)
  const tableId = created.schema?.table?.id
  if (!tableId) throw new Error('Expected the new table')
  const statusSchema = await tables.editTable({
    tableId, revision: created.schema?.table?.revision,
    change: { case: 'addColumn', value: { name: 'Status', kind: InternalColumnKind.VARCHAR } },
  }, auth)
  const fullSchema = await tables.editTable({
    tableId, revision: statusSchema.schema?.table?.revision,
    change: { case: 'addColumn', value: { name: 'Priority', kind: InternalColumnKind.INT } },
  }, auth)
  const [status, priority] = fullSchema.schema?.columns ?? []
  if (!status || !priority) throw new Error('Expected filter columns')
  for (const [label, priorityValue] of [['Open incident', 4], ['Needs review', 3], ['Open low', 1], ['Closed', 6]]) {
    await tables.editRow({
      tableId,
      change: { case: 'create', value: { valuesJson: { [status.id]: JSON.stringify(label), [priority.id]: JSON.stringify(priorityValue) } } },
    }, auth)
  }
  await page.goto(`/tables/${tableId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const sheet = page.getByRole('region', { name: 'Grouped table view fixture sheet' })
  const dialog = page.getByRole('dialog', { name: 'Filter rows' })
  const root = dialog.getByRole('group', { name: 'Row filters', exact: true })
  async function choose(label: string, value: string) {
    await dialog.getByRole('combobox', { name: label, exact: true }).click()
    await page.getByRole('option', { name: value, exact: true }).click()
  }
  await page.getByRole('button', { name: 'Filters', exact: true }).click()
  await root.getByRole('button', { name: 'Add condition', exact: true }).press('Enter')
  await choose('Condition 1 field', 'Priority')
  await choose('Condition 1 operator', 'Greater than')
  await dialog.getByLabel('Condition 1 value', { exact: true }).fill('2')
  await root.getByRole('button', { name: 'Add group', exact: true }).click()
  const group = dialog.getByRole('group', { name: 'Filter group 2', exact: true })
  await group.getByText('Any (OR)', { exact: true }).press('Enter')
  await group.getByRole('button', { name: 'Add condition', exact: true }).click()
  await choose('Condition 2.1 field', 'Status')
  await choose('Condition 2.1 operator', 'Starts with')
  await dialog.getByLabel('Condition 2.1 value', { exact: true }).fill('open')
  await group.getByRole('button', { name: 'Add condition', exact: true }).click()
  await choose('Condition 2.2 field', 'Status')
  await choose('Condition 2.2 operator', 'Ends with')
  await dialog.getByLabel('Condition 2.2 value', { exact: true }).fill('review')
  const groupedRpc = '**/wormation.v1.TableService/ListRowsWithFilterGroup'
  await page.route(groupedRpc, (route) => route.fulfill({ status: 501 }))
  await dialog.getByRole('button', { name: 'Apply filters', exact: true }).click()
  await expect(dialog.getByRole('alert')).toBeVisible()
  await page.unroute(groupedRpc)
  await dialog.getByRole('button', { name: 'Apply filters', exact: true }).click()
  await expect(sheet.getByText('Open incident', { exact: true })).toBeVisible()
  await expect(sheet.getByText('Needs review', { exact: true })).toBeVisible()
  await expect(sheet.getByText('Closed', { exact: true })).toHaveCount(0)
  await expect(sheet.getByText('Open low', { exact: true })).toHaveCount(0)

  await page.getByRole('button', { name: 'Filter Status', exact: true }).click()
  await expect(dialog.getByLabel('Condition 2.1 field', { exact: true })).toBeFocused()
  await dialog.getByLabel('Condition 2.1 value', { exact: true }).fill('')
  await dialog.getByRole('button', { name: 'Apply filters', exact: true }).click()
  await expect(dialog.getByRole('alert')).toContainText('filters.2.1')
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(sheet.getByText('Open incident', { exact: true })).toBeVisible()

  await page.getByRole('button', { name: 'Save as view', exact: true }).click()
  const save = page.getByRole('dialog', { name: 'Save as view' })
  await save.getByLabel('View name').fill('Open or review')
  await save.getByRole('button', { name: 'Save view', exact: true }).click()
  await expect(page).toHaveURL(/[?&]view=/)
  await page.reload()
  await expect(sheet.getByText('Needs review', { exact: true })).toBeVisible()
  await expect(sheet.getByText('Open low', { exact: true })).toHaveCount(0)
  const reader = await accounts.issueApiToken({ name: 'Grouped table view reader', scopes: ['tables:read'] }, auth)
  const readOnly = { headers: { Authorization: `Bearer ${reader.token}` } }
  const filterGroup = (await tables.listFilterViews({ tableId }, readOnly)).views[0]?.filterGroup
  if (!filterGroup) throw new Error('Expected the grouped view')
  expect(filterGroup.children).toHaveLength(2)
  expect((await tables.listViews({ tableId }, auth)).views).toHaveLength(0)
  const first = await tables.listRowsWithFilterGroup({ tableId, limit: 1, filterGroup }, readOnly)
  expect(first.rows[0]?.valuesJson[status.id]).toBe('"Open incident"')
  const second = await tables.listRowsWithFilterGroup({ tableId, limit: 1, filterGroup, cursor: first.nextCursor }, auth)
  expect(second.rows[0]?.valuesJson[status.id]).toBe('"Needs review"')
  await expect(tables.listRowsWithFilterGroup({
    tableId, cursor: first.nextCursor, filterGroup: { ...filterGroup, combinator: InternalFilterCombinator.OR },
  }, auth)).rejects.toMatchObject({ code: Code.FailedPrecondition })
  await expect(tables.createFilterView({ tableId, name: 'Unauthorized', filterGroup }, readOnly))
    .rejects.toMatchObject({ code: Code.PermissionDenied })

  const renamed = await tables.editTable({
    tableId, revision: fullSchema.schema?.table?.revision,
    change: { case: 'renameColumn', value: { id: status.id, name: 'State' } },
  }, auth)
  await page.reload()
  await expect(sheet.getByRole('columnheader').getByText('State', { exact: true })).toBeVisible()
  await expect(sheet.getByText('Needs review', { exact: true })).toBeVisible()
  await tables.editTable({
    tableId, revision: renamed.schema?.table?.revision,
    change: { case: 'deleteColumnId', value: status.id },
  }, auth)
  await page.reload()
  await expect(page.getByText('A column used by this view was deleted.', { exact: false })).toBeVisible()
  await expect(sheet.getByText('Needs review', { exact: true })).toHaveCount(0)
})
