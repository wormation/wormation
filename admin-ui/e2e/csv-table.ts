import { createClient } from '@connectrpc/connect'
import { test as base } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { TableService } from '../src/gen/wormation/v1/table_pb'
import { createTestTransport } from './transport'

const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }

async function csvFixture(baseURL: string) {
  const transport = createTestTransport(baseURL)
  const accounts = createClient(AuthService, transport)
  const { token } = await accounts.login(account)
  const auth = { headers: { Authorization: `Bearer ${token}` } }
  const api = createClient(TableService, transport)
  const ids: string[] = []
  const folders: string[] = []
  async function create(name: string, folderName?: string) {
    let folderId: string | undefined
    if (folderName) {
      folderId = (await api.saveTableFolder({ name: folderName }, auth)).folder?.id
      if (!folderId) throw new Error('Missing fixture folder')
      folders.push(folderId)
    }
    const change = folderId
      ? { case: 'createTable' as const, value: { name, folderId } }
      : { case: 'createName' as const, value: name }
    const { schema } = await api.editTable({ change }, auth)
    if (!schema?.table) throw new Error('Missing fixture table')
    ids.push(schema.table.id)
    return schema.table
  }
  async function cleanup() {
    for (const tableId of ids) {
      const { schema } = await api.getTable({ tableId }, auth)
      await api.editTable({ tableId, revision: schema?.table?.revision, change: { case: 'deleteTable', value: true } }, auth)
    }
    for (const folderId of folders) await api.deleteTableFolder({ folderId }, auth)
  }
  return { account, accounts, api, auth, create, cleanup, transport }
}

// All smoke tests share a tenant with a 50-table limit.
export const test = base.extend<{ csvTable: Awaited<ReturnType<typeof csvFixture>> }>({
  csvTable: async ({ baseURL }, use) => {
    if (!baseURL) throw new Error('Missing test URL')
    const fixture = await csvFixture(baseURL)
    try {
      await use(fixture)
    } finally {
      await fixture.cleanup()
    }
  },
})
