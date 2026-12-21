// @vitest-environment jsdom
import { CompletionContext } from '@codemirror/autocomplete'
import { undo } from '@codemirror/commands'
import { EditorState } from '@codemirror/state'
import { EditorView } from '@codemirror/view'
import { enableAutoUnmount, mount } from '@vue/test-utils'
import { afterEach, expect, it } from 'vitest'
import { nextTick, shallowRef } from 'vue'
import { dataFields, expressionInputPage, type InputPage } from '../dataMapping'
import JavascriptField from './JavascriptField.vue'
import { javascriptCompletion } from './javascriptCompletion'

enableAutoUnmount(afterEach)
const props = { nodeId: 'code', inputId: 'code-source', mode: 'all', modelValue: 'return items;' } satisfies InstanceType<typeof JavascriptField>['$props']
const sample = {
  nodeId: 'code', sourceNodeId: 'start', sourcePort: 'main', label: 'Start',
  offset: 20, items: [{ bookmark_id: 'secret', 'a-"b': 123, nested: { key: true } }],
}

it('suggests only in-scope bindings and inserts JavaScript paths without sample values', async () => {
  const complete = (doc: string, each = false) => javascriptCompletion(
    new CompletionContext(EditorState.create({ doc }), doc.length, true), each, dataFields(sample.items, false, ''),
  )
  expect((await complete(''))?.options.map(o => o.label)).toEqual(['items', 'fetch', 'expr'])
  expect((await complete('', true))?.options.map(o => o.label)).toContain('$index')
  expect(await complete('$json.')).toBeNull()
  for (const root of ['items[0]', '$json']) {
    const doc = `return ${root}.`
    const options = (await complete(doc, root === '$json'))?.options
    expect(options?.map(o => o.label)).toEqual(['bookmark_id', '["a-\\"b"]', 'nested', 'nested.key'])
    expect(JSON.stringify(options)).not.toContain('secret')
    const key = options?.[1]
    if (typeof key?.apply !== 'function') throw Error('Missing property completion')
    const view = new EditorView({ doc })
    try {
      key.apply(view, key, doc.length, doc.length)
      expect(view.state.doc.toString()).toBe(`return ${root}["a-\\"b"]`)
    } finally {
      view.destroy()
    }
  }
})

it('changes help and starter without replacing the editor, leaking samples or losing undo', async () => {
  const page = shallowRef<InputPage>()
  const wrapper = mount(JavascriptField, { props, global: { provide: { [expressionInputPage]: page } } })
  expect(wrapper.text()).toContain('Load input')
  const view = EditorView.findFromDOM(wrapper.get<HTMLElement>('.cm-editor').element)
  if (!view) throw Error('Missing editor')
  page.value = sample
  await nextTick()
  expect(wrapper.text()).toContain('Start, items 21–21')
  expect(wrapper.text()).not.toContain('secret')
  await wrapper.setProps({ mode: 'dynamic' })
  expect(wrapper.text()).toContain('Mode from expression')
  expect(wrapper.find('button').exists()).toBe(false)
  await wrapper.setProps({ mode: 'each' })
  expect(wrapper.text()).toContain('$index')
  expect(wrapper.emitted('update:modelValue')).toBeUndefined()
  await wrapper.get('button').trigger('click')
  expect(view.state.doc.toString()).toBe('return $json;')
  expect(undo(view)).toBe(true)
  expect(view.state.doc.toString()).toBe('return items;')
  await wrapper.setProps({ nodeId: 'other', modelValue: 'return { id: 1 };' })
  expect(wrapper.text()).toContain('Load input')
  expect(wrapper.find('button').exists()).toBe(false)
  page.value = undefined
  await wrapper.setProps({ nodeId: 'code' })
  expect(wrapper.text()).not.toContain('Start, items')
})

it('keeps read-only sources immutable', () => {
  const wrapper = mount(JavascriptField, { props: { ...props, mode: 'each', readonly: true } })
  expect(wrapper.find('button').exists()).toBe(false)
  expect(wrapper.get('.cm-content').attributes('contenteditable')).toBe('false')
})
