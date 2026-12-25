import { Code, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { TableService } from '../src/gen/wormation/v1/table_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { releaseTestTenants } from './tenant-fixture'

test.describe('folder-scoped names', () => {
  const slug = 'foreign-table-location'
  releaseTestTenants(slug)

  test('gRPC rejects foreign folders and preserves both tables on conflicts', async ({ baseURL }) => {
    if (!baseURL) throw new Error('Missing fixture URL')
    const transport = createTestTransport(baseURL)
    const team = createClient(TeamService, transport)
    const tables = createClient(TableService, transport)
    const { user, token } = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
    if (!user) throw new Error('Missing fixture owner')
    const auth = { headers: { Authorization: `Bearer ${token}` } }
    const { tenantId } = await team.createTenant({ name: 'Foreign table location', slug }, auth)
    await team.switchTenant({ tenantId }, auth)
    const { folder: foreign } = await tables.saveTableFolder({ name: 'Foreign' }, auth)
    await team.switchTenant({ tenantId: user.tenantId }, auth)
    const { folder } = await tables.saveTableFolder({ name: 'Local' }, auth)
    if (!foreign || !folder) throw new Error('Missing fixture folders')
    const create = (name: string, folderId?: string) =>
      tables.editTable({ change: { case: 'createTable', value: { name, folderId } } }, auth)
    const first = (await create('Local inventory')).schema?.table
    const second = (await create('Local inventory', folder.id)).schema?.table
    if (!first || !second) throw new Error('Missing inventory')
    const tableId = first.id
    for (const folderId of [foreign.id, crypto.randomUUID()]) {
      const error = { code: Code.NotFound, rawMessage: 'folder is unavailable' }
      await expect(create('Private', folderId)).rejects.toMatchObject(error)
      await expect(tables.moveTable({ tableId, folderId }, auth)).rejects.toMatchObject(error)
    }
    await expect(create(' LOCAL inventory ', folder.id)).rejects.toMatchObject({ code: Code.AlreadyExists })
    await expect(tables.moveTable({ tableId, folderId: folder.id }, auth)).rejects.toMatchObject({ code: Code.AlreadyExists })
    await expect(tables.moveTable({ tableId: second.id }, auth)).rejects.toMatchObject({ code: Code.AlreadyExists })
    for (const table of [first, second]) expect((await tables.getTable({ tableId: table.id }, auth)).schema?.table).toEqual(table)
    const rename = (revision: number, value: string) => tables.editTable({ tableId, revision, change: { case: 'renameName', value } }, auth)
    await rename(first.revision, 'Temporary inventory')
    await tables.moveTable({ tableId, folderId: folder.id }, auth)
    await expect(rename(first.revision + 1, 'Local inventory')).rejects.toMatchObject({ code: Code.AlreadyExists })
    await create('Temporary inventory')
  })
})

test('retry table dialogs and drag after a name conflict', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const tables = createClient(TableService, transport)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await createClient(AuthService, transport).login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const { folder } = await tables.saveTableFolder({ name: 'Shared inventory taken' }, auth)
  const { folder: free } = await tables.saveTableFolder({ name: 'Shared inventory available' }, auth)
  if (!folder || !free) throw new Error('Missing fixture folders')
  const name = 'Shared inventory'
  const { schema } = await tables.editTable({ change: { case: 'createName', value: name } }, auth)
  const source = schema?.table
  if (!source) throw new Error('Missing source')
  await tables.editTable({ change: { case: 'createTable', value: { name, folderId: folder.id } } }, auth)
  await page.goto('/tables')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  // Keep the source and both destinations in view even after other tests add rows.
  await page.getByRole('searchbox', { name: 'Search tables and folders' }).fill(name)
  const row = page.getByRole('row').filter({ has: page.locator(`a[href="/tables/${source.id}"]`) })
  const placement = async () => (await tables.getTable({ tableId: source.id }, auth)).schema?.table?.folderId
  const drag = row.getByTitle(`Drag table ${name}`, { exact: true })
  await drag.dragTo(page.getByRole('button', { name: folder.name, exact: true }))
  await expect(page.getByRole('alert')).toContainText('already exists in this folder')
  expect(await placement()).toBeUndefined()
  await row.getByRole('button', { name: `Actions for table ${name}` }).click()
  await page.getByRole('menuitem', { name: 'Move to folder' }).click()
  const move = page.getByRole('dialog', { name: 'Move to folder' })
  const destination = move.getByRole('combobox', { name: 'Destination folder' })
  await destination.click()
  await page.getByRole('option', { name: folder.name }).click()
  await move.getByRole('button', { name: 'Move', exact: true }).click()
  await expect(move.getByRole('alert')).toContainText('already exists in this folder')
  await expect(destination).toContainText(folder.name)
  await move.getByRole('button', { name: 'Cancel' }).click()
  await expect(move).toBeHidden()
  await drag.dragTo(page.getByRole('button', { name: free.name, exact: true }))
  await expect.poll(placement).toBe(free.id)
  await page.getByRole('button', { name: `Actions for folder ${folder.name}` }).click()
  await page.getByRole('menuitem', { name: 'New table', exact: true }).click()
  const create = page.getByRole('dialog', { name: 'New table' })
  await expect(create).toContainText(`Folder: ${folder.name}`)
  await create.getByLabel('Table name').fill(name)
  await create.getByRole('button', { name: 'Save' }).click()
  await expect(create.getByRole('alert')).toContainText('already exists in this folder')
  await expect(create.getByLabel('Table name')).toHaveValue(name)
  await create.getByLabel('Table name').fill('Different inventory')
  await create.getByRole('button', { name: 'Save' }).click()
  await page.getByRole('button', { name: 'Table actions' }).click()
  await page.getByRole('menuitem', { name: 'Edit table' }).click()
  const edit = page.getByRole('dialog', { name: 'Edit table' })
  const input = edit.getByLabel('Name', { exact: true })
  await input.fill(name)
  await edit.getByRole('button', { name: 'Save' }).click()
  await expect(edit.getByRole('alert')).toContainText('already exists in this folder')
  await expect(input).toHaveValue(name)
  await input.fill('Corrected inventory')
  await edit.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('heading', { name: 'Corrected inventory' })).toBeVisible()
})

test('organize tables by drag and by menu, and preserve the directory view', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('The table fixture requires a Playwright base URL')
  const transport = createTestTransport(baseURL)
  const accounts = createClient(AuthService, transport)
  const tables = createClient(TableService, transport)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const { token } = await accounts.login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const { schema } = await tables.editTable({ change: { case: 'createName', value: 'Folder test inventory' } }, auth)
  const table = schema?.table
  if (!table) throw new Error('Expected the seeded unfiled table')
  const { folder: source } = await tables.saveTableFolder({ name: 'Folder test source' }, auth)
  const { folder: destination } = await tables.saveTableFolder({ name: 'Folder test destination' }, auth)
  if (!source || !destination) throw new Error('Expected both root folders')
  const { folder: child } = await tables.saveTableFolder({ parentId: source.id, name: 'Folder test nested' }, auth)
  if (!child) throw new Error('Expected the nested folder')

  // Keep the source and destination in view even after other tests add rows.
  await page.setViewportSize({ width: 1920, height: 3000 })
  await page.goto('/tables')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const link = page.getByRole('link', { name: table.name, exact: true })
  const folderButton = (name: string) => page.getByRole('button', { name, exact: true })
  const unfiled = folderButton('Unfiled')
  const destinationButton = folderButton(destination.name)
  await expect(link).toBeVisible()
  await expect(unfiled).toHaveAttribute('aria-expanded', 'true')

  const placement = async () => (await tables.getTable({ tableId: table.id }, auth)).schema?.table?.folderId
  const drag = () => page.getByTitle(`Drag table ${table.name}`, { exact: true })
  await drag().dragTo(destinationButton)
  await expect.poll(placement).toBe(destination.id)
  await expect(destinationButton).toHaveAttribute('aria-expanded', 'true')
  await expect(link).toBeVisible()

  const search = page.getByRole('searchbox', { name: 'Search tables and folders' })
  await search.fill('DESTINATION')
  await expect(page).toHaveURL(/[?&]q=DESTINATION/)
  await expect(unfiled).toHaveCount(0)
  // The Unfiled target is restored during a drag even when search hides it.
  const data = await page.evaluateHandle(() => new DataTransfer())
  await drag().dispatchEvent('dragstart', { dataTransfer: data })
  await expect(unfiled).toBeVisible()
  await unfiled.dispatchEvent('dragover', { dataTransfer: data })
  await expect(unfiled.locator('xpath=ancestor::tr')).toHaveAttribute('data-drop-active', 'true')
  await page.keyboard.press('Escape')
  await expect(unfiled).toHaveCount(0)
  await data.dispose()
  await expect.poll(placement).toBe(destination.id)

  await folderButton('Flat list').click()
  await expect(page).toHaveURL(/[?&]view=flat/)
  await expect(page.getByRole('row', { name: /Folder test inventory.*Folder test destination/ })).toBeVisible()
  await page.reload()
  await expect(search).toHaveValue('DESTINATION')
  await expect(page.getByRole('columnheader', { name: 'Folder' })).toBeVisible()
  await page.goBack()
  await expect(page.getByRole('columnheader', { name: 'Folder' })).toHaveCount(0)
  await expect(search).toHaveValue('DESTINATION')
  await search.clear()
  await expect(unfiled).toBeVisible()

  await page.getByRole('button', { name: `Actions for table ${table.name}` }).press('Enter')
  await page.getByRole('menuitem', { name: 'Move to folder' }).press('Enter')
  const move = page.getByRole('dialog', { name: 'Move to folder' })
  await move.getByRole('combobox', { name: 'Destination folder' }).click()
  await page.getByRole('option', { name: 'Unfiled' }).click()
  await move.getByRole('button', { name: 'Move', exact: true }).click()
  await expect.poll(placement).toBeUndefined()
  await expect(link).toHaveAttribute('href', `/tables/${table.id}`)

  await folderButton(source.name).click()
  await page.getByTitle(`Drag folder ${source.name}`, { exact: true }).dragTo(folderButton(child.name))
  const tree = async () => (await tables.listTables({ includeFolders: true }, auth)).folders
  expect((await tree()).find(({ id }) => id === source.id)?.parentId).toBe('')
  await page.getByTitle(`Drag folder ${child.name}`, { exact: true }).dragTo(unfiled)
  await expect.poll(async () => (await tree()).find(({ id }) => id === child.id)?.parentId).toBe('')
  await page.reload()
  await expect(folderButton(child.name)).toBeVisible()
  await expect(folderButton(source.name)).toHaveAttribute('aria-expanded', 'true')

  await page.emulateMedia({ colorScheme: 'dark' })
  await expect(page.locator('html')).toHaveClass(/dark/)
  await page.getByRole('button', { name: `Actions for table ${table.name}` }).click()
  await page.getByRole('menuitem', { name: 'Move to folder' }).click()
  await move.getByRole('combobox', { name: 'Destination folder' }).click()
  await page.getByRole('option', { name: destination.name, exact: true }).click()
  await tables.deleteTableFolder({ folderId: destination.id }, auth)
  await move.getByRole('button', { name: 'Move', exact: true }).click()
  await expect(move.getByRole('alert')).toHaveText('folder is unavailable')
  expect(await placement()).toBeUndefined()
  await move.getByRole('combobox', { name: 'Destination folder' }).click()
  await expect(page.getByRole('option', { name: destination.name, exact: true })).toHaveCount(0)
  await page.keyboard.press('Escape')
  await move.getByRole('button', { name: 'Cancel' }).click()

  await page.getByRole('button', { name: `Actions for folder ${child.name}` }).click()
  await page.getByRole('menuitem', { name: 'New table', exact: true }).click()
  const create = page.getByRole('dialog', { name: 'New table' })
  await create.getByRole('textbox', { name: 'Table name' }).fill('Created in nested folder')
  await create.getByLabel('Search table icons').fill('📦')
  await create.getByRole('radio', { name: 'Package', exact: true }).check()
  await create.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('heading', { name: 'Created in nested folder' })).toBeVisible()
  const created = (await tables.listTables({ search: 'Created in nested folder' }, auth)).tables[0]
  expect(created?.folderId).toBe(child.id)
  expect(created?.icon).toBe('emoji:📦')
  await page.goto('/tables?view=flat')
  await expect(page.getByRole('link', { name: 'Created in nested folder', exact: true })
    .locator('[data-resource-icon="emoji:📦"]')).toBeVisible()
})

test('gRPC table directory permissions distinguish reading, row editing, and organizing', async ({ baseURL }) => {
  if (!baseURL) throw new Error('The table fixture requires a Playwright base URL')
  const transport = createTestTransport(baseURL)
  const accounts = createClient(AuthService, transport)
  const tables = createClient(TableService, transport)
  const { token } = await accounts.login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const issue = async (label: string, scopes: string[]) => {
    const result = await accounts.issueApiToken({ name: `Folder ${label}`, scopes }, auth)
    return { headers: { Authorization: `Bearer ${result.token}` } }
  }
  const reader = await issue('read', ['tables:read'])
  const writer = await issue('row write', ['tables:read', 'tables:write'])
  const manager = await issue('manage', ['tables:read', 'tables:manage'])
  const { folder } = await tables.saveTableFolder({ name: 'Managed folder' }, manager)
  if (!folder) throw new Error('Expected a folder')
  const { schema } = await tables.editTable({
    change: { case: 'createTable', value: { name: 'Managed placement', folderId: folder.id } },
  }, manager)
  if (!schema?.table) throw new Error('Expected an atomically placed table')
  expect(schema.table.folderId).toBe(folder.id)
  const result = await tables.listTables({ includeFolders: true }, reader)
  expect(result.folders.find(({ id }) => id === folder.id)?.hasContents).toBe(true)
  expect((await tables.listTables({ search: 'managed placement' }, reader)).folders).toEqual([])
  for (const options of [reader, writer]) {
    await expect(tables.moveTable({ tableId: schema.table.id }, options)).rejects.toMatchObject({ code: Code.PermissionDenied })
    await expect(tables.saveTableFolder({ folderId: folder.id, name: 'Unauthorized' }, options)).rejects.toMatchObject({ code: Code.PermissionDenied })
    await expect(tables.deleteTableFolder({ folderId: folder.id }, options)).rejects.toMatchObject({ code: Code.PermissionDenied })
  }
  await expect(tables.deleteTableFolder({ folderId: folder.id }, manager)).rejects.toMatchObject({ code: Code.FailedPrecondition })
  const moved = await tables.moveTable({ tableId: schema.table.id }, manager)
  expect(moved.table?.folderId).toBeUndefined()
  expect(moved.table?.revision).toBe(schema.table.revision)
  await tables.deleteTableFolder({ folderId: folder.id }, manager)
})
