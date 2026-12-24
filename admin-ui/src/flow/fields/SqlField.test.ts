import { create } from '@bufbuild/protobuf'
import { EditorView } from '@codemirror/view'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { ref } from 'vue'
import { afterEach, expect, it, vi } from 'vitest'
import { credentialClient } from '@/api/client'
import { NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import { fromGraph, toGraph } from '../convert'
import { expressionInputPage, expressionNodes, expressionRunFields, mappingTarget } from '../dataMapping'
import NodeConfigPanel from '../NodeConfigPanel.vue'
import type { Config } from '../schema'
import { fixedSource } from './expressionValue'
import SqlField from './SqlField.vue'
import { identifier } from './sql'

vi.mock('@/stores/auth', () => ({ useAuthStore: () => ({}) }))
vi.mock('@/api/client', () => ({
  credentialClient: { beginDatabaseCatalog: vi.fn() },
  flowClient: { countNodeDedupData: vi.fn(), clearNodeDedupData: vi.fn(), listExpressionFunctions: async () => ({ functions: [] }) },
  errorMessage: String,
}))
enableAutoUnmount(afterEach)
afterEach(() => vi.useRealTimers())

function parametersPanel(kind: string, config: Config) {
  // jsdom cannot measure CodeMirror text ranges.
  vi.useFakeTimers({ toFake: ['requestAnimationFrame', 'cancelAnimationFrame'] })
  const nodeType = create(NodeTypeSchema, { type: `integration.${kind}`, configSchemaJson: JSON.stringify({ fields: [
    { name: 'parameters', label: 'Bound parameters (JSON array)', type: 'code', expression: true, default: '[]' },
  ] }) })
  return mount(NodeConfigPanel, {
    props: { nodeId: 'db', nodeType, config },
    global: { provide: {
      [mappingTarget]: vi.fn(), [expressionInputPage]: ref(), [expressionNodes]: ref([]), [expressionRunFields]: ref([]),
    } },
  })
}

it.each([
  ['postgres', 'query', '["{{ $json.value }}"]'],
  ['mysql', 'execute', '["{{ $json.id }}", true, null]'],
  ['mariadb', 'query', '{{ $json.params }}'],
])('saves and reopens %s %s parameters as per-item templates', async (kind, operation, parameters) => {
  const config = { operation, sqlVersion: 1, sqlMode: 'each' }
  const wrapper = parametersPanel(kind, config)
  await vi.waitFor(() => expect(wrapper.find('.cm-editor').exists()).toBe(true))
  const editor = EditorView.findFromDOM(wrapper.get<HTMLElement>('.cm-editor').element)
  if (!editor) throw Error('Missing parameter editor')
  editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: parameters } })
  const updated = wrapper.emitted<[Config]>('update:config')?.at(-1)?.[0]
  expect(updated).toEqual({ ...config, parameters })
  if (!updated) throw Error('Missing config update')
  const saved = fromGraph([{
    id: 'db', position: { x: 0, y: 0 },
    data: { type: `integration.${kind}`, config: updated, disabled: false },
  }], [])
  const reopened = parametersPanel(kind, toGraph(saved).nodes[0].data.config)
  await flushPromises()
  expect(reopened.get('.cm-content').text()).toBe(parameters)
  expect(reopened.emitted('update:config')).toBeUndefined()
})

it('opens native parameter arrays without rewriting them and confirms conversion to literal text', async () => {
  const parameters = ['{{ $json.id }}', 42, false, null]
  const wrapper = parametersPanel('postgres', { parameters })
  await vi.waitFor(() => expect(wrapper.get('.cm-content').text()).toBe(JSON.stringify(parameters)))
  const plain = wrapper.findAll('button').find(button => button.text() === 'Plain')
  if (!plain) throw Error('Missing Plain toggle')
  await plain.trigger('click')
  expect(wrapper.text()).toContain('Keep as text')
  expect(wrapper.emitted('update:config')).toBeUndefined()
})

it('keeps previously escaped parameters literal until Expression is selected', async () => {
  const parameters = '["{{ $json.value }}"]'
  const wrapper = parametersPanel('postgres', { parameters: fixedSource(parameters) })
  expect(wrapper.get<HTMLTextAreaElement>('textarea').element.value).toBe(parameters)
  expect(wrapper.text()).toContain('Choose Expression to evaluate')
  expect(wrapper.emitted('update:config')).toBeUndefined()
  const expression = wrapper.findAll('button').find(button => button.text() === 'Expression')
  if (!expression) throw Error('Missing Expression toggle')
  await expression.trigger('click')
  expect(wrapper.emitted('update:config')).toEqual([[{ parameters }]])
})

for (const [kind, dialect] of [['postgres', 'PostgreSQL'], ['mysql', 'MySQL'], ['mariadb', 'MariaDB'], ['oracle', 'Oracle']] as const) {
  it.each([undefined, 'query', 'execute'])(`${dialect} %s isolates literal SQL and preserves other fields`, async operation => {
    const sql = kind === 'oracle' ? ' SELECT :1 FROM dual;  ' : kind === 'postgres' ? '  SELECT $$a$b$$ -- test\n' : ' SELECT `a``b` /* test */\n'
    const config = { operation, sql, parameters: ['{{ $json.id }}'], unknown: 'kept', ...(operation && kind !== 'oracle' ? { sqlVersion: 1, sqlMode: 'once' } : {}) }
    const nodeType = create(NodeTypeSchema, { type: `integration.${kind}`, configSchemaJson: JSON.stringify({ fields: [
      { name: 'operation', type: 'select', default: 'query' },
      { name: 'databaseTarget', type: 'databaseTarget', showIf: { operation: ['select'] } },
      { name: 'sql', label: 'Statement', type: 'code', required: true, showIf: { operation: ['query', 'execute'] } },
    ] }) })
    const wrapper = mount(NodeConfigPanel, {
      props: { nodeId: 'db', nodeType, config },
      global: { stubs: {
        FieldInput: true, SqlCode: { props: ['modelValue'], template: `<textarea :value="modelValue" @input="$emit('update:modelValue', $event.target.value)" />` },
        NodeEditorDialog: { props: ['open'], template: '<div v-if="open" role="dialog"><slot/><slot name="actions"/></div>' },
      } },
    })
    await vi.waitFor(() => expect(wrapper.findComponent(SqlField).exists()).toBe(true))
    expect(wrapper.getComponent(SqlField).props('dialect')).toBe(dialect)
    if (kind === 'oracle') expect(wrapper.text()).not.toContain('Enable direct SQL')
    else if (!operation) expect(wrapper.text()).toContain('Enable direct SQL')
    async function click(text: string) {
      const button = wrapper.findAll('button').find(b => b.text() === text)
      if (!button) throw new Error(text)
      await button.trigger('click')
    }
    const edit = () => wrapper.get<HTMLTextAreaElement>('[role=dialog] textarea')
    await click('Expand editor')
    await edit().setValue('discard')
    await click('Cancel')
    await click('Expand editor')
    expect(edit().element.value).toBe(sql)
    await click('Apply to node')
    expect(wrapper.emitted('update:config')).toBeUndefined()
    await click('Expand editor')
    await edit().setValue(sql + '  ')
    await click('Apply to node')
    expect(wrapper.emitted('update:config')).toEqual([[{ ...config, sql: sql + '  ' }]])
    expect(credentialClient.beginDatabaseCatalog).not.toHaveBeenCalled()
    await click('Expand editor')
    await wrapper.setProps({ readonly: true })
    await flushPromises()
    expect(wrapper.text()).not.toContain('Expand editor')
    expect(wrapper.find('[role=dialog]').exists()).toBe(false)
    await wrapper.setProps({ config: { ...config, operation: 'insert' } })
    expect(wrapper.findComponent(SqlField).exists()).toBe(false)
  })
}

it('quotes each name independently', () => {
  expect(identifier('PostgreSQL', 'a.b', 'a"b')).toBe('"a.b"."a""b"')
  expect(identifier('SQL Server', 'dbo', 'a]b')).toBe('[dbo].[a]]b]')
  expect(identifier('Oracle', 'SALES', 'Order lines')).toBe('"SALES"."Order lines"')
  expect(identifier('MariaDB', 'select', 'a`b')).toBe('`select`.`a``b`')
})
