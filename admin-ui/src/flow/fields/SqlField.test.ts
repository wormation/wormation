import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, it, vi } from 'vitest'
import { credentialClient } from '@/api/client'
import { NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import NodeConfigPanel from '../NodeConfigPanel.vue'
import SqlField from './SqlField.vue'
import { identifier } from './sql'

vi.mock('@/stores/auth', () => ({ useAuthStore: () => ({}) }))
vi.mock('@/api/client', () => ({ credentialClient: { beginDatabaseCatalog: vi.fn() }, flowClient: { countNodeDedupData: vi.fn(), clearNodeDedupData: vi.fn() }, errorMessage: String }))
enableAutoUnmount(afterEach)

for (const [kind, dialect] of [['postgres', 'PostgreSQL'], ['mysql', 'MySQL'], ['mariadb', 'MariaDB']] as const) {
  it.each([undefined, 'query', 'execute'])(`${dialect} %s isolates literal SQL and preserves other fields`, async operation => {
    const sql = kind === 'postgres' ? '  SELECT $$a$b$$ -- test\n' : ' SELECT `a``b` /* test */\n'
    const config = { operation, sql, parameters: ['{{ $json.id }}'], unknown: 'kept', ...(operation ? { sqlVersion: 1, sqlMode: 'once' } : {}) }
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
    if (!operation) expect(wrapper.text()).toContain('Enable direct SQL')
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
  expect(identifier('MariaDB', 'select', 'a`b')).toBe('`select`.`a``b`')
})
