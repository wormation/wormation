import { Code, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { TableService } from '../src/gen/wormation/v1/table_pb'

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
