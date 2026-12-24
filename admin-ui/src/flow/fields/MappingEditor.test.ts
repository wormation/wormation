import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, test, vi } from 'vitest'
import { computed } from 'vue'
import { flowClient, tableClient } from '@/api/client'
import { GetTableResponseSchema, InternalColumnKind } from '@/gen/wormation/v1/table_pb'
import InternalTableNodeConfig from '@/tables/InternalTableNodeConfig.vue'
import { PreviewMappingResponseSchema, SuggestMappingResponseSchema } from '@/gen/wormation/v1/flow_pb'
import { editorAssistant } from '../assistant'
import { DATA_FIELD, expressionInputPage } from '../dataMapping'
import MappingEditor from './MappingEditor.vue'
import ExpressionButton from './ExpressionButton.vue'
import { aiCandidates, discover, key, mappingContext, mappingNeighbors, matchFields, tableFields, type Table } from './mapping'

vi.mock('@/stores/auth', () => ({ useAuthStore: () => ({}) }))
vi.mock('@/api/client', () => ({
  tableClient: { getTable: vi.fn(), listTables: async () => ({ tables: [] }) },
  flowClient: { previewMapping: vi.fn(), suggestMapping: vi.fn(), listExpressionFunctions: async () => ({ functions: [] }) },
  credentialClient: {
    beginDatabaseCatalog: async () => ({ jobId: 'columns' }),
    getDatabaseCatalog: async () => ({ status: 'succeeded', names: ['customer_id', 'address'], columns: [] }),
  },
  errorMessage: String,
}))
enableAutoUnmount(afterEach)
const sources = discover([{ email: 'private', customer_id: '007', surname: 'L.' }])
const targets = discover([{ email: '', customerId: '', familyName: '' }])

test('exact paths win, normalized matches are reviewable and ambiguous or generated fields are not proposed', () => {
  const source = discover([{ user_id: 1, 'user-id': 2, 'a.b': 'hello', a: { b: 'world' }, id: 5 }])
  const target = [...discover([{ userId: 1, user_id: 1, 'a.b': '', a: { b: 2 } }]), { path: ['id'], type: 'number', generated: true }]
  const { candidates, issues } = matchFields(source, target, [])
  expect(issues.get(key(['userId']))).toBe('Ambiguous')
  expect(issues.get(key(['a', 'b']))).toBe('Check types')
  expect(candidates.filter(c => c.selected).map(c => c.rule.from)).toEqual([['user_id'], ['a.b']])
  expect(matchFields(source, target, candidates.map(c => c.rule)).candidates).toEqual([])
  expect(() => aiCandidates([{ target: 12, source: 0, transform: 'copy', reason: '' }], sources, targets)).toThrow()
})

function editor(tables: Table[] = [], unconfiguredOutputs: string[] = []) {
  const wrapper = mount(MappingEditor, {
    attachTo: document.body,
    props: { nodeId: 'map', runId: 'r', config: { version: 1, rules: [], targets } },
    global: {
      provide: {
        [expressionInputPage]: computed(() => ({ nodeId: 'map', runId: 'r', items: [{ email: 'private', customer_id: '007', surname: 'L.' }] })),
        [mappingContext]: computed(() => ({ flowId: 'flow', tables, unconfiguredOutputs, unconfiguredInternal: [], mappedKeys: new Set<string>() })),
        [editorAssistant]: computed(() => () => {}),
      },
      renderStubDefaultSlot: true,
      stubs: { Dialog: true, DialogContent: true, DialogTitle: true, DialogDescription: true, ExpressionEditor: true },
    },
  })
  async function click(text: string) {
    const button = wrapper.findAll('button').find(b => b.text() === text)
    if (!button) throw new Error(`Missing ${text}`)
    await button.trigger('click')
  }
  return { wrapper, click }
}

test('preserves a transform through schema refresh and auto-map, clearing stale errors on edit', async () => {
  const { wrapper, click } = editor()
  const rule = { from: ['email'], to: ['email'], transforms: ['{{ trim($value) }}'] }
  await wrapper.setProps({ config: { version: 2, rules: [rule], targets } })
  await click('Edit field mapping')
  await click('Use input page')
  await click('Use schema')
  await click('Auto-map')
  await click('Apply selected')
  vi.mocked(flowClient.previewMapping).mockResolvedValueOnce(create(PreviewMappingResponseSchema, { resultsJson: '[{"error":"Row 1: email: transform 1 failed"}]' }))
  await click('Preview 1 rows')
  await flushPromises()
  expect(wrapper.text()).toContain('Check step 1')
  await wrapper.get('[aria-label="Remove step 1"]').trigger('click')
  expect(wrapper.text()).not.toContain('Preview results')
  await click('Undo')
  vi.mocked(flowClient.previewMapping).mockResolvedValueOnce(create(PreviewMappingResponseSchema, { resultsJson: '[]' }))
  await click('Apply mapping')
  await flushPromises()
  expect(wrapper.emitted('apply')?.[0]?.[0]).toMatchObject({ version: 2, rules: expect.arrayContaining([rule]) })
})

test('manual connections survive auto-map, undo and save without sample values', async () => {
  const { wrapper, click } = editor()
  await click('Edit field mapping')
  await wrapper.get('[data-end=\'source["surname"]\'] button').trigger('click')
  await wrapper.get('[data-end=\'target["familyName"]\'] button').trigger('click')
  await click('Auto-map')
  await click('Apply selected')
  expect(wrapper.findAll('article')).toHaveLength(3)
  await click('Undo')
  expect(wrapper.findAll('article')).toHaveLength(1)
  vi.mocked(flowClient.previewMapping).mockResolvedValueOnce(create(PreviewMappingResponseSchema, { resultsJson: '[]' }))
  await click('Apply mapping')
  await flushPromises()
  const config = wrapper.emitted('apply')?.[0]?.[0]
  expect(config).toMatchObject({ rules: [{ from: ['surname'], to: ['familyName'] }] })
  expect(JSON.stringify(config)).not.toContain('private')
})

const internalSchema = create(GetTableResponseSchema, { schema: { columns: [
  { id: 'a', key: 'email_3', spec: { name: 'Email', kind: InternalColumnKind.VARCHAR } },
  { id: 'b', key: 'active', spec: { kind: InternalColumnKind.BOOLEAN } },
  { id: 'c', key: 'count', spec: { kind: InternalColumnKind.INT } },
] } })

test('discovers internal main rows and writable keys, excluding page, delete and generated row IDs on create', async () => {
  const node = (id: string, operation?: string) => ({ id, data: { type: 'core.internal_table', config: { tableId: id, operation } } })
  const { tables } = mappingNeighbors('map', [node('list'), node('page'), node('deleted', 'delete'), node('out', 'create')], [
    { source: 'list', target: 'map' }, { source: 'page', target: 'map', sourceHandle: 'page' },
    { source: 'deleted', target: 'map' }, { source: 'map', target: 'out' },
  ])
  expect(tables.map(t => t.id)).toEqual(['list', 'out'])
  vi.mocked(tableClient.getTable).mockResolvedValue(internalSchema)
  const { wrapper, click } = editor(tables)
  await click('Edit field mapping')
  await wrapper.get('[aria-label="source table"]').setValue('list')
  await flushPromises()
  await click('Use schema')
  expect(wrapper.get('[data-end=\'source["id"]\']').text()).toContain('uuid')
  await click('Add or load fields')
  await wrapper.get('[aria-label="target table"]').setValue('out')
  await flushPromises()
  await click('Use schema')
  expect(wrapper.find('[data-end=\'target["id"]\']').exists()).toBe(false)
  expect(wrapper.get('[data-end=\'target["email_3"]\']').text()).toContain('varchar')
  expect(matchFields(sources, [{ path: ['email_3'], displayName: 'Email', type: 'varchar' }], []).candidates[0]?.rule)
    .toEqual({ from: ['email'], to: ['email_3'] })
  await click('Auto-map')
  await click('Apply selected')
  expect(wrapper.findAll('article')).toHaveLength(3)
  const update: Table = { id: 'out', name: 'Write', config: { tableId: 'out', operation: 'update' }, internal: true, direction: 'target' }
  const signal = new AbortController().signal
  expect((await tableFields(update, signal)).map(f => f.path[0])).toEqual(['id', 'revision', 'email_3', 'active', 'count'])
  vi.mocked(tableClient.getTable).mockResolvedValueOnce(create(GetTableResponseSchema))
  await expect(tableFields(update, signal)).rejects.toThrow('unavailable')
})

test('Select Rows locks legacy pagination and respects read-only v2 inspection', async () => {
  const wrapper = mount(InternalTableNodeConfig, {
    props: { nodeId: 'read', modelValue: { cursor: 'abc' } },
    global: { stubs: { SimpleSelect: true } },
  })
  const toggle = '[aria-label="Paginate results"]'
  const cursor = '[aria-label="Page cursor or expression"]'
  expect(wrapper.get(toggle).attributes('disabled')).toBeDefined()
  expect(wrapper.get<HTMLInputElement>(cursor).element.value).toBe('abc')
  await wrapper.setProps({ behaviorVersion: 2 })
  expect(wrapper.find(cursor).exists()).toBe(false)
  await wrapper.setProps({ readonly: true, modelValue: { pagination: true, cursor: 'abc' } })
  expect(wrapper.get(toggle).attributes('disabled')).toBeDefined()
  expect(wrapper.get(cursor).attributes('disabled')).toBeDefined()
})

test('Insert row adds only selected columns, accepts input drops and omits removed columns', async () => {
  vi.mocked(tableClient.getTable).mockResolvedValueOnce(internalSchema)
  const wrapper = mount(InternalTableNodeConfig, {
    props: { nodeId: 'write', runId: 'run', modelValue: { tableId: 'out', operation: 'create' } },
    global: { stubs: { SimpleSelect: true } },
  })
  await flushPromises()
  expect(wrapper.text()).toContain('Column values')
  expect(wrapper.find('[aria-label="Email"]').exists()).toBe(false)
  await wrapper.get('[aria-label="Add column"]').trigger('click')
  await wrapper.get('[aria-label="Select column"]').setValue('a')
  expect(wrapper.emitted('update:modelValue')?.[0]?.[0]).toMatchObject({ operation: 'create', values: { a: null } })
  await wrapper.get('[aria-label="Add column"]').trigger('click')
  expect(wrapper.find('[aria-label="Select column"] option[value="a"]').exists()).toBe(false)
  await wrapper.get('[aria-label="Cancel adding column"]').trigger('click')
  await wrapper.get('[aria-label="Email"]').trigger('drop', {
    dataTransfer: { getData: (type: string) => type === DATA_FIELD ? '{{ $json.email }}' : '' },
  })
  expect(wrapper.emitted('update:modelValue')?.at(-1)?.[0]).toMatchObject({ values: { a: '{{ $json.email }}' } })
  await vi.dynamicImportSettled()
  await flushPromises()
  expect(wrapper.get('.cm-content').text()).toContain('$json.email')
  expect(wrapper.findAll('.cm-line span').some(token => token.text().includes('$json'))).toBe(true)
  const preview = wrapper.getComponent(ExpressionButton)
  expect(preview.props()).toMatchObject({ nodeId: 'write', runId: 'run', templateMode: true, value: '{{ $json.email }}' })
  preview.vm.$emit('apply', '{{ $json.contact.email }}')
  await flushPromises()
  expect(wrapper.emitted('update:modelValue')?.at(-1)?.[0]).toMatchObject({ values: { a: '{{ $json.contact.email }}' } })
  const type = wrapper.get('[aria-label="Value type for Email"]')
  await type.setValue('set')
  expect(wrapper.find('.cm-content').exists()).toBe(false)
  expect(wrapper.find('[aria-label="Email uses an expression"]').exists()).toBe(false)
  await type.setValue('expression')
  await flushPromises()
  expect(wrapper.get('.cm-content').text()).toContain('{{  }}')
  expect(wrapper.text()).toContain('Enter an expression inside double braces.')
  await wrapper.get('[aria-label="Remove column Email"]').trigger('click')
  expect(wrapper.find('[aria-label="Email"]').exists()).toBe(false)
  expect(wrapper.emitted('update:modelValue')?.at(-1)?.[0]).toEqual({ tableId: 'out', operation: 'create', values: {}, clear: [] })
  await wrapper.setProps({ readonly: true })
  expect(wrapper.find('[aria-label="Add column"]').exists()).toBe(false)
})

test('collection mappings keep array values, validate previews and disable conflict keys', async () => {
  const { candidates } = matchFields([{ path: ['labels'], type: 'array' }], [{ path: ['labels'], type: 'tags' }], [])
  expect(candidates[0]?.selected).toBe(true)
  vi.mocked(tableClient.getTable).mockResolvedValueOnce(create(GetTableResponseSchema, { schema: { columns: [
    { id: 'a', key: 'labels', spec: { name: 'Labels', kind: InternalColumnKind.TAGS } },
    { id: 'b', key: 'colors', spec: { name: 'Colors', kind: InternalColumnKind.MULTI_SELECT } },
  ] } }))
  const wrapper = mount(InternalTableNodeConfig, {
    props: { nodeId: 'write', modelValue: { tableId: 'out', operation: 'upsert', values: { a: '{{ $json.labels }}', b: [] } } },
    global: { stubs: { SimpleSelect: true } },
  })
  await flushPromises()
  await vi.dynamicImportSettled()
  for (const name of ['Labels', 'Colors']) {
    expect(wrapper.get(`[aria-label="Conflict key for ${name}"]`).attributes('disabled')).toBeDefined()
  }
  const validate = wrapper.getComponent(ExpressionButton).props('previewIssue')
  expect(validate?.(['a,b', 'c'])).toBe('')
  expect(validate?.('a,b')).toContain('array')
  expect(validate?.(['foo', ' foo '])).toContain('Duplicate')
  wrapper.unmount()
})

test('upsert accepts mapped conflict keys and works on both sides of Map Fields', async () => {
  const nodes = ['in', 'out'].map(id => ({ id, data: { type: 'core.internal_table', config: { tableId: id, operation: 'upsert' } } }))
  const context = mappingNeighbors('map', nodes, [{ source: 'in', target: 'map' }, { source: 'map', target: 'out' }])
  expect(context.tables.map(t => t.direction)).toEqual(['source', 'target'])
  vi.mocked(tableClient.getTable).mockResolvedValueOnce(internalSchema)
  const wrapper = mount(InternalTableNodeConfig, {
    props: { nodeId: 'write', modelValue: { tableId: 'out', operation: 'upsert', values: { a: '{{ $json.email }}' } } },
    global: { stubs: { SimpleSelect: true, TableNodeValue: true } },
  })
  await flushPromises()
  expect(wrapper.findAll('input[type="checkbox"]')).toHaveLength(1)
  await wrapper.get('[aria-label="Conflict key for Email"]').setValue(true)
  expect(wrapper.emitted('update:modelValue')?.[0]?.[0]).toMatchObject({ keys: ['a'], values: { a: '{{ $json.email }}' } })
  await wrapper.get('[aria-label="Remove column Email"]').trigger('click')
  expect(wrapper.emitted('update:modelValue')?.at(-1)?.[0]).toMatchObject({ keys: [] })
})

test('Use mapped fields binds stable column IDs without replacing values, clears or row IDs', async () => {
  const rules = ['email_3', 'active', 'count', 'id', 'revision'].map(name => ({ to: [name], from: [name] }))
  const context = mappingNeighbors('out', [{ id: 'map', data: { type: 'core.mapFields', config: { rules } } }], [{ source: 'map', target: 'out' }])
  vi.mocked(tableClient.getTable).mockResolvedValueOnce(internalSchema)
  const wrapper = mount(InternalTableNodeConfig, {
    props: { nodeId: 'write', modelValue: { tableId: 'out', operation: 'update', values: { b: false }, clear: ['c'], rowId: 'manual' } },
    global: {
      provide: { [mappingContext]: computed(() => ({ flowId: 'flow', ...context })) },
      stubs: { SimpleSelect: true, TableNodeValue: true },
    },
  })
  await flushPromises()
  const button = wrapper.findAll('button').find(b => b.text() === 'Use mapped fields')
  expect(button).toBeDefined()
  await button?.trigger('click')
  expect(wrapper.emitted('update:modelValue')?.[0]?.[0]).toMatchObject({
    values: { a: '{{ $json.email_3 }}', b: false }, clear: ['c'], rowId: 'manual', revision: '{{ $json.revision }}',
  })
})

test('AI requires schema confirmation and an edit invalidates late replies', async () => {
  const { wrapper, click } = editor()
  await click('Edit field mapping')
  await click('Suggest with AI')
  expect(flowClient.suggestMapping).not.toHaveBeenCalled()
  let release = () => {}
  vi.mocked(flowClient.suggestMapping).mockReturnValueOnce(new Promise(resolve => {
    release = () => resolve(create(SuggestMappingResponseSchema, { suggestionsJson: '[{"source":0,"target":0,"reason":"stale","transform":"copy"}]' }))
  }))
  await click('Send schema')
  expect(vi.mocked(flowClient.suggestMapping).mock.calls[0]?.[0].fieldsJson).toBe(JSON.stringify({ sources, targets }))
  await wrapper.get('[aria-label="Literal for familyName"]').trigger('click')
  release()
  await flushPromises()
  expect(wrapper.text()).not.toContain('stale')
})

test('schema refresh needs confirmation and exposes broken connections', async () => {
  const { wrapper, click } = editor()
  await click('Edit field mapping')
  await wrapper.get('[data-end=\'source["email"]\'] button').trigger('click')
  await wrapper.get('[data-end=\'target["email"]\'] button').trigger('click')
  await click('Add or load fields')
  await click('From example')
  await wrapper.get('#target-example').setValue('{"address":""}')
  await click('Review replacement')
  expect(wrapper.text()).toContain('− email')
  expect(wrapper.text()).not.toContain('Broken connection')
  await click('Use schema')
  expect(wrapper.text()).toContain('Broken connection')
  await click('Apply mapping')
  expect(wrapper.emitted('apply')).toBeUndefined()
})

test('explains database discovery and supports a typed target without JSON or a connected node', async () => {
  const { wrapper, click } = editor()
  await wrapper.setProps({ config: { version: 1, rules: [] } })
  expect(wrapper.text()).toContain('connect the Map Fields output')
  await click('Edit field mapping')
  expect(wrapper.text()).toContain('PostgreSQL, MySQL, MariaDB, Oracle Database or Microsoft SQL Server')
  expect(wrapper.find('#target-example').exists()).toBe(false)
  await wrapper.get('[data-end=\'source["customer_id"]\'] button').trigger('click')
  await wrapper.get('input[placeholder="e.g. customerId"]').setValue('contactId')
  await wrapper.get('select[aria-label="Target data type"]').setValue('string')
  await click('Add and connect')
  expect(wrapper.get('[aria-label="Conversion"]').element).toHaveProperty('value', 'string')
  vi.mocked(flowClient.previewMapping).mockResolvedValueOnce(create(PreviewMappingResponseSchema, { resultsJson: '[]' }))
  await click('Apply mapping')
  await flushPromises()
  expect(wrapper.emitted('apply')?.[0]?.[0]).toMatchObject({
    targets: [{ path: ['contactId'], type: 'string' }],
    rules: [{ from: ['customer_id'], to: ['contactId'], type: 'string' }],
  })
})

test('shows the operation to fix or the connected table picker', async () => {
  const incomplete = editor([], ['Destination DB'])
  await incomplete.click('Edit field mapping')
  await incomplete.click('Add or load fields')
  expect(incomplete.wrapper.text()).toContain('Set Destination DB to Insert row or Upsert row')
  const ready = editor([{ id: 'out', name: 'Write', config: { relation: 'customers' }, direction: 'target' }])
  await ready.click('Edit field mapping')
  await ready.click('Add or load fields')
  expect(ready.wrapper.get('[aria-label="target table"]').text()).toContain('customers')
  expect(ready.wrapper.text()).not.toContain('connect the Map Fields output')
})

test('using a table schema returns to the first target column with setup collapsed', async () => {
  const { wrapper, click } = editor([{ id: 'out', name: 'Write', direction: 'target',
    config: { credential: 'db', namespace: 'public', relation: 'customers' } }])
  await click('Edit field mapping')
  const pane = wrapper.get('[aria-label="Target fields"]')
  await pane.get('[aria-label="Search target"]').setValue('email')
  await click('Add or load fields')
  pane.element.scrollTop = 200
  await pane.get('[aria-label="target table"]').setValue('out')
  await flushPromises()
  await click('Use schema')
  await flushPromises()
  expect(pane.element.scrollTop).toBe(0)
  expect(pane.get('[data-end]').text()).toContain('customer_id')
  expect(pane.find('[aria-label="target table"]').exists()).toBe(false)
  expect(pane.get('[aria-label="Target data type"]').isVisible()).toBe(false)
  await click('Add or load fields')
  expect(pane.get('[aria-label="target table"]').text()).toContain('customers')
})

test('example JSON shows detected paths and keeps example values out of the mapping', async () => {
  const { wrapper, click } = editor()
  await wrapper.setProps({ config: { version: 1, rules: [] } })
  await click('Edit field mapping')
  await click('From example')
  await wrapper.get('#target-example').setValue('{"contact":')
  expect(wrapper.text()).toContain('Invalid JSON')
  await wrapper.get('#target-example').setValue('{"contact":{"address":"sample@example.test"}}')
  expect(wrapper.text()).toContain('contact.address')
  await click('Use detected fields')
  await wrapper.get('[data-end=\'source["email"]\'] button').trigger('click')
  await wrapper.get('[data-end=\'target["contact","address"]\'] button').trigger('click')
  vi.mocked(flowClient.previewMapping).mockResolvedValueOnce(create(PreviewMappingResponseSchema, { resultsJson: '[]' }))
  await click('Apply mapping')
  await flushPromises()
  const config = wrapper.emitted('apply')?.[0]?.[0]
  expect(config).toMatchObject({ rules: [{ from: ['email'], to: ['contact', 'address'] }] })
  expect(JSON.stringify(config)).not.toContain('sample@example.test')
})
