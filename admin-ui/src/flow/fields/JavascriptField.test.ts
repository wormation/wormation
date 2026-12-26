// @vitest-environment jsdom
import { redo, undo, undoDepth } from '@codemirror/commands'
import { forEachDiagnostic, forceLinting } from '@codemirror/lint'
import { EditorView } from '@codemirror/view'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, it, vi } from 'vitest'
import { nextTick, shallowRef } from 'vue'
import { expressionInputPage, type InputPage } from '../dataMapping'
import { insertExample } from './javascriptEditor'
import * as formatter from './javascriptFormat'
import JavascriptField from './JavascriptField.vue'

enableAutoUnmount(afterEach)
// jsdom cannot measure text. The browser tests cover layout.
Range.prototype.getClientRects = () => Object.assign([], { item: () => null })

const props = { nodeId: 'code', inputId: 'code-source', mode: 'all', modelValue: 'return items;' } satisfies InstanceType<typeof JavascriptField>['$props']
const sample = {
  nodeId: 'code', sourceNodeId: 'start', sourcePort: 'main', label: 'Start', offset: 0, items: [{ name: 'secret' }],
}

async function field(patch: Partial<InstanceType<typeof JavascriptField>['$props']> = {}, page = shallowRef<InputPage>()) {
  const wrapper = mount(JavascriptField, {
    props: { ...props, ...patch }, global: { provide: { [expressionInputPage]: page } },
  })
  await vi.waitFor(() => { expect(wrapper.find('.cm-editor').exists()).toBe(true) })
  const view = EditorView.findFromDOM(wrapper.get<HTMLElement>('.cm-editor').element)
  if (!view) throw Error('Missing editor')
  function formatButton() {
    const button = wrapper.findAll('button').find(b => b.text() === 'Format code')
    if (!button) throw Error('Missing Format code button')
    return button
  }
  return { wrapper, view, formatButton }
}

async function problems(view: EditorView) {
  const found: { message: string; actions: Map<string, () => void> }[] = []
  forceLinting(view)
  await flushPromises()
  forEachDiagnostic(view.state, (d, from, to) => found.push({
    message: d.message, actions: new Map(d.actions?.map(a => [a.name, () => { a.apply(view, from, to) }])),
  }))
  return found
}

it('explains the mode in one line and links it to the editor', async () => {
  const { wrapper } = await field()
  const help = () => wrapper.get('#code-source-help').text()
  expect(help()).toBe('Runs once · items is an array · return an array of objects')
  expect(wrapper.get('.cm-content').attributes('aria-describedby')).toBe('code-source-help')
  expect(wrapper.find('.cm-lineNumbers').exists()).toBe(true)
  await wrapper.setProps({ mode: 'each' })
  expect(help()).toBe('Runs once per item · $json is the current item · return one object')
  await wrapper.setProps({ mode: 'dynamic' })
  expect(help()).toContain('decided at run time')
})

it('keeps the script, cursor and undo when the mode changes', async () => {
  const { wrapper, view } = await field({ modelValue: 'const a = 1;\nreturn items;' })
  view.dispatch({ changes: { from: 0, insert: '// x\n' }, selection: { anchor: 3 } })
  await wrapper.setProps({ modelValue: view.state.doc.toString() })
  expect(await problems(view)).toEqual([])
  await wrapper.setProps({ mode: 'each' })
  expect(EditorView.findFromDOM(wrapper.get<HTMLElement>('.cm-editor').element)).toBe(view)
  expect(view.state.selection.main.anchor).toBe(3)
  const [problem] = await problems(view)
  expect(problem?.message).toContain('one object')
  expect(problem?.actions.has('Use matching example')).toBe(false)
  problem?.actions.get('Switch to All items')?.()
  expect(wrapper.emitted('switch-mode')).toEqual([['all']])
  expect(undo(view)).toBe(true)
  expect(view.state.doc.toString()).toBe('const a = 1;\nreturn items;')
})

it('offers the matching example for an untouched script', async () => {
  const { wrapper, view } = await field({ mode: 'each' })
  ;(await problems(view))[0]?.actions.get('Use matching example')?.()
  expect(view.state.doc.toString()).toBe('return $json;')
  expect(wrapper.emitted('update:modelValue')).toEqual([['return $json;']])
  expect(undo(view)).toBe(true)
  expect(view.state.doc.toString()).toBe('return items;')
})

it('adds examples to edited scripts as comments', async () => {
  const { view } = await field({ modelValue: 'const text = `a\nb`;\nreturn [{ text }];' })
  view.dispatch({ selection: { anchor: view.state.doc.line(3).from + 4 } })
  insertExample(view, 'Summarize', 'return [];')
  expect(view.state.doc.toString()).toBe('const text = `a\nb`;\n// Summarize:\n// return [];\nreturn [{ text }];')
  expect(undo(view)).toBe(true)
  // The second line starts inside a template.
  view.dispatch({ selection: { anchor: view.state.doc.line(2).from } })
  insertExample(view, 'Summarize', 'return [];')
  expect(view.state.doc.toString()).toMatch(/^\/\/ Summarize:\n\/\/ return \[\];\nconst text/)
})

it('names the input source without sample values and drops stale input', async () => {
  const page = shallowRef<InputPage | undefined>(sample)
  const { wrapper } = await field({}, page)
  expect(wrapper.text()).toContain('Fields from Start')
  expect(wrapper.text()).not.toContain('secret')
  await wrapper.setProps({ nodeId: 'other' })
  expect(wrapper.text()).toContain('Load input')
  await wrapper.setProps({ nodeId: 'code' })
  page.value = undefined
  await nextTick()
  expect(wrapper.text()).toContain('Load input')
})

it('lists the names of the mode in the reference', async () => {
  const { wrapper } = await field()
  const toggle = wrapper.findAll('button').find(b => b.text() === 'Reference')
  expect(toggle?.attributes('aria-expanded')).toBe('false')
  await toggle?.trigger('click')
  const reference = wrapper.get('[aria-label="Code reference"]')
  expect(reference.text()).toContain('fetch(url)')
  expect(reference.text()).not.toContain('$json')
  await wrapper.setProps({ mode: 'each' })
  expect(reference.text()).toContain('$json')
})

it('formats the whole script in one edit and maps the selection head to the new text', async () => {
  const source = 'return {...$json,position:$index+1}'
  const expected = 'return { ...$json, position: $index + 1 };'
  const { wrapper, view, formatButton } = await field({ mode: 'each', modelValue: source })
  view.dispatch({ selection: { anchor: 10, head: source.indexOf('sition') } })
  await formatButton().trigger('click')
  await vi.waitFor(() => expect(view.state.doc.toString()).toBe(expected))
  expect(view.state.selection.main.head).toBe(expected.indexOf('sition'))
  await formatButton().trigger('click')
  await vi.waitFor(() => expect(formatButton().attributes('aria-busy')).toBe('false'))
  expect(wrapper.emitted('update:modelValue')).toEqual([[expected]])
  expect(undoDepth(view.state)).toBe(1)
  expect(undo(view)).toBe(true)
  expect(view.state.doc.toString()).toBe(source)
  expect(redo(view)).toBe(true)
  expect(view.state.doc.toString()).toBe(expected)
})

it('shows a parse location without changing history and clears it on edit', async () => {
  const source = 'const first=1;\nreturn ( ;'
  const { wrapper, view, formatButton } = await field({ mode: 'dynamic', modelValue: source })
  await formatButton().trigger('click')
  await vi.waitFor(() => expect(wrapper.get('[role="alert"]').text()).toContain('line 2, column 10'))
  expect(view.state.doc.toString()).toBe(source)
  expect(undoDepth(view.state)).toBe(0)
  expect(wrapper.emitted('update:modelValue')).toBeUndefined()
  view.dispatch({ changes: { from: 0, to: source.length, insert: 'return items' } })
  await nextTick()
  expect(wrapper.find('[role="alert"]').exists()).toBe(false)
  await formatButton().trigger('click')
  await vi.waitFor(() => expect(view.state.doc.toString()).toBe('return items;'))
  expect(wrapper.emitted('switch-mode')).toBeUndefined()
})

it.each(['edit', 'node', 'mode', 'readonly', 'close'])('ignores a pending format after %s', async change => {
  const { wrapper, view, formatButton } = await field()
  let finish: () => void = () => { throw Error('Missing format request') }
  const spy = vi.spyOn(formatter, 'formatJavascript').mockImplementationOnce(() => new Promise(resolve => {
    finish = () => resolve(change === 'node' ? { error: 'Stale error' } : { source: 'stale', cursor: 0 })
  }))
  try {
    await formatButton().trigger('click')
    expect(formatButton().attributes('disabled')).toBeDefined()
    if (change === 'edit') view.dispatch({ changes: { from: 0, insert: '// new\n' } })
    if (change === 'node') await wrapper.setProps({ nodeId: 'other' })
    if (change === 'mode') await wrapper.setProps({ mode: 'each' })
    if (change === 'readonly') await wrapper.setProps({ readonly: true })
    if (change === 'close') wrapper.unmount()
    finish()
    await flushPromises()
    expect(view.state.doc.toString()).toBe(change === 'edit' ? '// new\nreturn items;' : props.modelValue)
    if (change !== 'close') expect(wrapper.find('[role="alert"]').exists()).toBe(false)
  } finally {
    spy.mockRestore()
  }
})

it('disables formatting for whitespace', async () => {
  const { formatButton } = await field({ modelValue: ' \n  ' })
  expect(formatButton().attributes('disabled')).toBeDefined()
})

it('shows the size near the limit', async () => {
  const { wrapper } = await field()
  expect(wrapper.text()).not.toContain('KiB')
  await wrapper.setProps({ modelValue: 'x'.repeat(60_000) })
  expect(wrapper.text()).toContain('58.6 of 64 KiB')
})

it('focuses a requested line once', async () => {
  const { wrapper, view } = await field({ modelValue: 'a;\nb;\nc;', line: 2 })
  await flushPromises()
  expect(view.state.selection.main.head).toBe(3)
  expect(wrapper.emitted('line-shown')).toHaveLength(1)
})

it('keeps read-only sources immutable but navigable', async () => {
  const { wrapper, view } = await field({ mode: 'each', readonly: true })
  expect(wrapper.text()).not.toContain('Examples')
  expect(wrapper.text()).not.toContain('Format code')
  expect(wrapper.get('.cm-content').attributes()).toMatchObject({ contenteditable: 'false', tabindex: '0' })
  expect(wrapper.find('.cm-lineNumbers').exists()).toBe(true)
  expect(await problems(view)).toEqual([])
})
