import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, it } from 'vitest'
import { createPinia } from 'pinia'
import { NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import NodeSidePanel from '../NodeSidePanel.vue'
import StickyNoteEditor from './StickyNoteEditor.vue'

afterEach(() => localStorage.removeItem('wormation.note.mode'))

it('serializes task toggles and leaves pasted tag source inert', async () => {
  const view = mount(StickyNoteEditor, { props: { config: { text: '- [ ] Check this\n\n<img src="https://invalid.example/test">' } } })
  await flushPromises()
  expect(view.find('.tiptap img').exists()).toBe(false)
  await view.get('.tiptap input[type=checkbox]').setValue(true)
  expect(view.emitted('change')?.at(-1)).toMatchObject([{ text: expect.stringContaining('- [x] Check this') }])
  view.unmount()
})

it('allows only web and mail links in the Markdown toolbar', async () => {
  const view = mount(StickyNoteEditor, { props: { config: { text: 'Reference' } }, global: { stubs: { PopoverPortal: { template: '<div><slot /></div>' } } } })
  await flushPromises()
  await view.findAll('button').find(b => b.text() === 'Markdown')?.trigger('click')
  view.get('textarea').element.select()
  await view.get('[aria-label="Link"]').trigger('click')
  await flushPromises()
  const input = view.get('[aria-label="Link URL"]')
  const apply = view.findAll('button').find(b => b.text() === 'Apply link')
  await input.setValue('javascript:alert(1)')
  expect(apply?.attributes('disabled')).toBeDefined()
  await input.setValue('mailto:example@example.org')
  expect(apply?.attributes('disabled')).toBeUndefined()
  await input.setValue('https://example.org')
  await apply?.trigger('click')
  expect(view.emitted('change')?.at(-1)).toEqual([{ text: '[Reference](https://example.org)' }])
  view.unmount()
})

it('renders the same canonical text in both modes and follows external edits', async () => {
  const text = '# Title\n\n**bold** *italic* `code` [site](https://example.org)\n\n- item\n\n1. first\n\n- [x] done\n\n> quote'
  const view = mount(StickyNoteEditor, { props: { config: { text } } })
  await flushPromises()
  const switchMode = async (label: string) => {
    const button = view.findAll('button').find(b => b.text() === label)
    if (!button) throw Error(`Missing ${label}`)
    await button.trigger('click')
    await flushPromises()
  }
  await switchMode('Markdown')
  expect(view.get('textarea').element.value).toBe(text)
  await switchMode('Rich text')
  for (const selector of ['h1', 'strong', 'em', 'code', 'ul', 'ol', 'input[type=checkbox]', 'blockquote', 'a']) {
    expect(view.get('.tiptap').find(selector).exists(), selector).toBe(true)
  }
  await view.setProps({ config: { text: 'Replacement' } })
  expect(view.get('.tiptap').text()).toBe('Replacement')
  await view.get('[aria-label="Heading"]').setValue('2')
  expect(view.emitted('change')?.at(-1)).toEqual([{ text: '## Replacement' }])
  await switchMode('Markdown')
  view.get('textarea').element.select()
  await view.get('[aria-label="Bold"]').trigger('click')
  expect(view.emitted('change')?.at(-1)).toEqual([{ text: '**Replacement**' }])
  await view.setProps({ readonly: true })
  expect(view.get('textarea').element.readOnly).toBe(true)
  await switchMode('Rich text')
  expect(view.get('.tiptap').attributes('contenteditable')).toBe('false')
  expect(view.find('[role=toolbar]').exists()).toBe(false)
  view.unmount()
})

it('offers note-specific controls without execution tabs', async () => {
  const view = mount(NodeSidePanel, {
    props: { nodeId: 'n', nodeType: create(NodeTypeSchema, { type: 'core.note' }), config: { kind: 'tip' },
      maxWidth: 700, inputs: [], outputs: [], inputSources: [], inputTriggers: [], upstreamNodes: [], triggerFields: [] },
    global: { plugins: [createPinia()] },
  })
  await flushPromises()
  expect(view.findAll('[role=tab]').map(tab => tab.text())).toEqual(['Note', 'Description'])
  expect(view.get('strong').text()).toBe('Tip')
  expect(view.text()).toContain('Display name')
  expect(view.text()).toContain('Edit as JSON')
  expect(view.text()).not.toContain('Test this node')
  view.unmount()
})
