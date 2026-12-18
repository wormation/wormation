import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, test, vi } from 'vitest'
import { ref } from 'vue'
import { DATA_FIELD } from '../dataMapping'
import type { Config } from '../schema'
import DatabaseWriteField from './DatabaseWriteField.vue'
import { switchWriteMode } from './databaseWrite'
import { tableFields, type Field } from './mapping'

vi.mock('@/api/client', () => ({
  flowClient: { listExpressionFunctions: async () => ({ functions: [] }) },
  errorMessage: String,
}))
vi.mock('./mapping', async importOriginal => ({
  ...await importOriginal<typeof import('./mapping')>(),
  tableFields: vi.fn(),
}))
afterEach(() => {
  vi.useRealTimers()
  vi.clearAllMocks()
})
enableAutoUnmount(afterEach)

// CodeMirror measures text on the next frame. jsdom has no Range.getClientRects;
// exercise editor transactions here and leave layout to the Chromium tests.
function deferEditorLayout() {
  vi.useFakeTimers({ toFake: ['requestAnimationFrame', 'cancelAnimationFrame'] })
}

const target = { credential: 'test', namespace: 'shop', relation: 'customers' }
const columns: Field[] = [
  { path: ['id'], type: 'integer', required: true, nullable: false },
  { path: ['code'], type: 'text', nullable: true },
  { path: ['created'], type: 'timestamp', hasDefault: true },
  { path: ['derived'], type: 'text', generated: true },
]

function editor(initial: Config, driver = 'integration.postgres') {
  const config = ref(initial)
  const wrapper = mount(DatabaseWriteField, {
    props: { nodeId: 'write', driver, config: initial, onChange: (next: Config) => {
      config.value = next
      void wrapper.setProps({ config: next })
    } },
    global: { stubs: { ExpressionEditor: true } },
  })
  return { wrapper, config }
}

test('column expressions render highlighted tokens in the shared editor', async () => {
  deferEditorLayout()
  const wrapper = mount(DatabaseWriteField, {
    props: { nodeId: 'write', config: { operation: 'insert', writeFields: [{ column: 'id', expression: '{{ $json.id }}' }] } },
  })
  await vi.dynamicImportSettled()
  await flushPromises()
  expect(wrapper.get('.cm-content').text()).toContain('$json.id')
  expect(wrapper.findAll('.cm-line span').some(token => token.text().includes('$json'))).toBe(true)
})

test('a discovered zoned PostgreSQL column gets an explicit clock shortcut, preserving existing mappings', async () => {
  deferEditorLayout()
  vi.mocked(tableFields).mockResolvedValue([
    ...columns, { path: ['event'], type: 'timestamp(6) with time zone' }, { path: ['other'], type: 'timestamptz' },
  ])
  const initial = { ...target, operation: 'insert', writeFields: [
    { column: 'event', literal: '' }, { column: 'created', literal: '' }, { column: 'other', expression: '{{ $json.other }}' },
  ] }
  const wrapper = mount(DatabaseWriteField, {
    props: { nodeId: 'write', driver: 'integration.postgres', config: initial,
      onChange: (config: Config) => { void wrapper.setProps({ config }) } },
  })
  await vi.dynamicImportSettled()
  await flushPromises()
  expect(wrapper.emitted('change')).toBeUndefined()
  const shortcuts = wrapper.findAll('button').filter(b => b.text() === 'Use current time')
  expect(shortcuts).toHaveLength(1)
  await shortcuts[0]?.trigger('click')
  await vi.dynamicImportSettled()
  await flushPromises()
  expect(wrapper.props('config').writeFields).toEqual([
    { column: 'event', expression: '{{ $now }}' }, ...initial.writeFields.slice(1),
  ])
  expect(wrapper.text()).not.toContain('Use current time')
  await wrapper.get('[aria-label="Value type for event"]').setValue('null')
  expect(wrapper.text()).not.toContain('Use current time')
  expect(wrapper.props('config').writeFields).toContainEqual({ column: 'event', literal: null })
  await wrapper.get('[aria-label="Value type for event"]').setValue('omit')
  expect(wrapper.props('config').writeFields).toEqual(initial.writeFields.slice(1))
  vi.mocked(tableFields).mockResolvedValue([{ path: ['created'], type: 'timestamptz' }])
  await wrapper.setProps({ config: { ...wrapper.props('config'), relation: 'events' } })
  await flushPromises()
  expect(wrapper.text()).toContain('Use current time')
  await wrapper.setProps({ driver: 'integration.mysql' })
  await flushPromises()
  expect(wrapper.text()).not.toContain('Use current time')
  expect(wrapper.props('config').writeFields).toEqual(initial.writeFields.slice(1))
})

test.each([undefined, '{}', ' {  } ', ''])('defaults empty writes (%j) to Fields and allows explicit JSON editing', async values => {
  const { wrapper, config } = editor({ operation: 'upsert', values })
  expect(wrapper.get('[aria-pressed="true"]').text()).toBe('Fields')
  expect(wrapper.emitted('change')).toBeUndefined()
  await wrapper.get('[aria-pressed="false"]').trigger('click')
  expect(wrapper.get('textarea').element.value).toBe('{}')
  await wrapper.get('textarea').setValue('')
  expect(wrapper.find('textarea').exists()).toBe(true)
  await wrapper.get('[aria-pressed="false"]').trigger('click')
  await wrapper.get('[aria-label="Add column"]').trigger('click')
  await wrapper.get('[aria-label="Column name"]').setValue('id')
  await wrapper.get('[aria-label="Column name"]').trigger('keydown.enter')
  expect(config.value).not.toHaveProperty('values')
  expect(config.value.writeFields).toEqual([{ column: 'id', literal: '' }])
})

test.each(['integration.postgres', 'integration.mysql', 'integration.mariadb'])('%s maps typed values and composite keys without writing omitted columns', async driver => {
  vi.mocked(tableFields).mockResolvedValue(columns)
  const { wrapper, config } = editor({ ...target, operation: 'insert', values: '{}' }, driver)
  await flushPromises()
  expect(wrapper.find('[aria-label="id"]').exists()).toBe(false)
  await wrapper.get('[aria-label="Add column"]').trigger('click')
  expect(wrapper.text()).toContain('DB default')
  expect(wrapper.find('option[value="derived"]').exists()).toBe(false)
  expect(wrapper.emitted('change')).toBeUndefined()
  await wrapper.get('[aria-label="Select column"]').setValue('id')
  await wrapper.get('[aria-label="id"]').trigger('drop', { dataTransfer: { getData: (key: string) => key === DATA_FIELD ? '{{ $json.id }}' : '' } })
  expect(config.value).not.toHaveProperty('values')
  await wrapper.get('[aria-label="Add column"]').trigger('click')
  expect(wrapper.find('[aria-label="Select column"] option[value="id"]').exists()).toBe(false)
  await wrapper.get('[aria-label="Select column"]').setValue('code')
  await wrapper.get('[aria-label="code"]').setValue('007')
  expect(config.value.writeFields).toEqual([{ column: 'id', expression: '{{ $json.id }}' }, { column: 'code', literal: '007' }])
  await wrapper.setProps({ config: { ...config.value, operation: 'upsert' } })
  await wrapper.get('[aria-label="Conflict key id"]').setValue(true)
  await wrapper.get('[aria-label="Conflict key code"]').setValue(true)
  expect(config.value.keys).toBe('id, code')
  await wrapper.get('[aria-label="Value type for code"]').setValue('null')
  expect(config.value.writeFields).toContainEqual({ column: 'code', literal: null })
  await wrapper.get('[aria-label="Value type for code"]').setValue('omit')
  expect(config.value.keys).toBe('id')
  expect(config.value.writeFields).toEqual([{ column: 'id', expression: '{{ $json.id }}' }])
  await wrapper.get('[aria-label="Value type for id"]').setValue('number')
  await wrapper.get('[aria-label="id"]').setValue('42')
  await wrapper.get('[aria-label="Add column"]').trigger('click')
  await wrapper.get('[aria-label="Select column"]').setValue('code')
  await wrapper.get('[aria-label="Value type for code"]').setValue('false')
  expect(config.value.writeFields).toEqual([{ column: 'id', literal: 42 }, { column: 'code', literal: false }])
  await wrapper.get('[aria-label="Column id"]').setValue('created')
  expect(config.value.keys).toBe('created')
  expect(config.value.writeFields).toContainEqual({ column: 'created', literal: 42 })
  await wrapper.get('[aria-label="Remove column created"]').trigger('click')
  expect(config.value.keys).toBe('')
  await wrapper.setProps({ config: { ...config.value, $expressions: { keys: '{{ $json.keys }}' } } })
  expect(wrapper.find('[aria-label="Conflict key id"]').exists()).toBe(false)
  expect(tableFields).toHaveBeenCalledTimes(1)
})

test('manual fields survive failed discovery and a stale response cannot retarget them', async () => {
  let resolveColumns: (fields: Field[]) => void = () => { throw new Error('Missing catalog request') }
  const pending = new Promise<Field[]>(resolve => { resolveColumns = resolve })
  vi.mocked(tableFields).mockReturnValueOnce(pending).mockRejectedValueOnce(new Error('Offline'))
  const { wrapper, config } = editor({ ...target, operation: 'insert' })
  await wrapper.get('[aria-label="Add column"]').trigger('click')
  await wrapper.get('button.justify-self-start').trigger('click')
  await wrapper.get('[aria-label="Column name"]').setValue('customer')
  await wrapper.get('[aria-label="Column name"]').trigger('keydown.enter')
  await wrapper.get('[aria-label="customer"]').setValue('Sam')
  await wrapper.setProps({ config: { ...config.value, relation: 'another' } })
  resolveColumns(columns)
  await flushPromises()
  expect(wrapper.text()).toContain('Offline')
  expect(wrapper.text()).not.toContain('Generated')
  expect(config.value.writeFields).toEqual([{ column: 'customer', literal: 'Sam' }])
})

test('converts static JSON in one edit, reopens and restores the original config on undo', async () => {
  const initial = { operation: 'insert', values: '{ "a": false, "b": 0, "c": null, "d": "007" }' }
  const { wrapper, config } = editor(initial)
  await wrapper.get('button[aria-pressed="false"]').trigger('click')
  expect(wrapper.emitted('change')).toHaveLength(1)
  expect(config.value).not.toHaveProperty('values')
  const reopened = editor(JSON.parse(JSON.stringify(config.value)))
  expect(reopened.wrapper.get<HTMLInputElement>('[aria-label="d"]').element.value).toBe('007')
  expect(JSON.parse(String(switchWriteMode(config.value)?.values))).toEqual(JSON.parse(initial.values))
  await wrapper.setProps({ config: initial })
  expect(wrapper.get<HTMLTextAreaElement>('textarea').element.value).toBe(initial.values)
  await wrapper.get('textarea').setValue('{}')
  expect(wrapper.find('textarea').exists()).toBe(true)
})

test('whole-object JSON requires explicit reset and cancel preserves the original', async () => {
  const original = { operation: 'upsert', keys: 'id', values: '{{ $json }}' }
  const { wrapper, config } = editor(original)
  const click = async (label: string) => wrapper.findAll('button').find(button => button.text() === label)?.trigger('click')
  await click('Fields')
  await click('Cancel')
  expect(wrapper.emitted('change')).toBeUndefined()
  await click('Fields')
  await click('Reset and switch')
  expect(config.value).toEqual({ operation: 'upsert', writeFields: [] })
  for (const values of ['{', '{"a":1,"a":2}', '{"a":9007199254740993}', '{"a":[]}', '{"a":"{{ $json.a }}"}']) {
    expect(switchWriteMode({ values })).toBeUndefined()
  }
  expect(switchWriteMode({ writeFields: [{ column: 'a', literal: '{{ untouched }}' }] })).toBeUndefined()
  expect(switchWriteMode({ writeFields: [{ column: 'a', expression: '{{ $json.a }}' }] })).toBeUndefined()
})
