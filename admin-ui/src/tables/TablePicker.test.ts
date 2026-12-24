import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { reactive } from 'vue'
import { tableClient } from '@/api/client'
import { GetTableResponseSchema, ListTablesResponseSchema, type ListTablesResponse } from '@/gen/wormation/v1/table_pb'
import InternalTableNodeConfig from './InternalTableNodeConfig.vue'
import TablePicker from './TablePicker.vue'
import { tableChoices } from './tableChoices'

const auth = reactive({ user: { tenantId: 'first' } })
vi.mock('@/stores/auth', () => ({ useAuthStore: () => auth }))
vi.mock('@/api/client', () => ({
  tableClient: { listTables: vi.fn(), getTable: vi.fn() }, errorMessage: String,
}))
enableAutoUnmount(afterEach)
const directory = create(ListTablesResponseSchema, {
  tables: [
    { id: 'eu', name: 'Orders', folderId: 'sales' },
    { id: 'root', name: 'Orders' },
    { id: 'unknown', name: 'Orders', folderId: 'gone' },
  ],
  folders: [{ id: 'sales', path: ['Europe', 'Sales'] }],
})
beforeEach(() => {
  auth.user.tenantId = 'first'
  vi.mocked(tableClient.listTables).mockReset().mockResolvedValue(directory)
  vi.mocked(tableClient.getTable).mockReset().mockResolvedValue(create(GetTableResponseSchema))
})
function open(tableId: string, readonly = false) {
  return mount(InternalTableNodeConfig, {
    props: { nodeId: 'read', readonly, modelValue: { tableId, filters: [], keys: ['a'], values: { a: 2 }, cursor: 'next' } },
    global: { stubs: { SimpleSelect: true, TableNodeFilters: true } },
  })
}

test('preserves IDs including unresolved folders, and excludes only the source when linking', async () => {
  expect(tableChoices(directory, 'eu').map(o => [o.value, o.description])).toEqual([
    ['unknown', 'Folder unavailable'], ['root', 'Unfiled'],
  ])
  const view = open('unknown', true)
  await flushPromises()
  const control = view.get('[aria-label="Internal table"]')
  expect(control.text()).toContain('Folder unavailable')
  expect(control.attributes('disabled')).toBeDefined()
  expect(view.emitted('update:modelValue')).toBeUndefined()
})

test('a different ID alone resets the dependent fields', async () => {
  const view = open('eu')
  await flushPromises()
  const picker = view.getComponent(TablePicker)
  picker.vm.$emit('update:modelValue', 'eu')
  expect(view.emitted('update:modelValue')).toBeUndefined()
  picker.vm.$emit('update:modelValue', 'root')
  expect(view.emitted('update:modelValue')?.[0]?.[0]).toMatchObject({
    tableId: 'root', filters: undefined, values: undefined, keys: undefined, cursor: undefined,
  })
})

test('missing IDs and failed schema or list requests stay visible', async () => {
  vi.mocked(tableClient.getTable).mockRejectedValueOnce(Error('schema failed'))
  const view = open('missing')
  await flushPromises()
  expect(view.text()).toContain('Unavailable table')
  expect(view.get('[role=alert]').text()).toContain('schema failed')
  vi.mocked(tableClient.listTables).mockRejectedValueOnce(Error('list failed'))
  auth.user.tenantId = 'second'
  await flushPromises()
  expect(view.get('[role=alert]').text()).toContain('list failed')
  expect(view.get('[aria-label="Internal table"]').attributes('disabled')).toBeDefined()
})

test('late responses cannot repopulate another tenant’s picker', async () => {
  let finish: ((response: ListTablesResponse) => void) | undefined
  vi.mocked(tableClient.listTables).mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
  const view = open('eu')
  expect(view.text()).toContain('Loading tables')
  expect(tableClient.listTables).toHaveBeenCalledWith({ includeFolders: true }, expect.anything())
  vi.mocked(tableClient.listTables).mockResolvedValueOnce(create(ListTablesResponseSchema))
  auth.user.tenantId = 'second'
  await flushPromises()
  finish?.(directory)
  await flushPromises()
  expect(view.text()).toContain('Unavailable table')
  expect(view.text()).not.toContain('Europe')
})
