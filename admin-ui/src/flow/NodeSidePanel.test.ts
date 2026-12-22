import { enableAutoUnmount, mount } from '@vue/test-utils'
import { nextTick } from 'vue'
import { afterEach, expect, it } from 'vitest'
import NodeSidePanel from './NodeSidePanel.vue'

enableAutoUnmount(afterEach)

function panel() {
  return mount(NodeSidePanel, {
    attachTo: document.body,
    props: {
      nodeId: 'original', config: { existing: true }, maxWidth: 850,
      inputs: [], outputs: [], inputSources: [], inputTriggers: [], upstreamNodes: [], triggerFields: [],
    },
    global: {
      stubs: {
        NodeEditorDialog: {
          props: ['open'],
          template: '<div v-if="open" role="dialog"><slot /></div>',
        },
      },
    },
  })
}

it.each(['{"pending":42}', '{"incomplete":'])('moves one inspector with pending text %s', async text => {
  const wrapper = panel()
  const json = wrapper.findAll('button').find(button => button.text() === 'Edit as JSON')
  if (!json) throw new Error('Missing JSON switch')
  await json.trigger('click')
  const inline = wrapper.get('textarea')
  await inline.setValue(text)
  const toggle = wrapper.get('[data-toggle-details]')
  await inline.trigger('blur', { relatedTarget: toggle.element })
  for (let i = 0; i < 2; i++) {
    await toggle.trigger('click')
    await nextTick()
    expect(wrapper.get('[role=dialog] textarea').element).toBe(inline.element)
    await toggle.trigger('click')
    expect(wrapper.find('[role=dialog]').exists()).toBe(false)
    expect(wrapper.get('textarea').element.value).toBe(text)
  }
  expect(wrapper.emitted('update:config')).toBeUndefined()
  expect(wrapper.emitted('run')).toBeUndefined()
  await toggle.trigger('click')
  await wrapper.setProps({ nodeId: 'another', config: {} })
  expect(wrapper.find('[role=dialog]').exists()).toBe(false)
  expect(wrapper.find('textarea').exists()).toBe(false)
})

it('emits one update for one edit across layout changes', async () => {
  const wrapper = panel()
  await wrapper.get('[data-toggle-details]').trigger('click')
  await wrapper.get('[role=dialog] input[id^=display-name]').setValue('Split products')
  await wrapper.get('[data-toggle-details]').trigger('click')
  expect(wrapper.emitted('update:name')).toEqual([['Split products']])
  expect(wrapper.emitted('update:config')).toBeUndefined()
})

it('keeps inspection available when editing is revoked', async () => {
  const wrapper = panel()
  await wrapper.get('[data-toggle-details]').trigger('click')
  await wrapper.setProps({ readonly: true })
  expect(wrapper.get('[role=dialog]').find('[aria-label="Delete node"]').exists()).toBe(false)
  expect(wrapper.find('input[id^=display-name]').exists()).toBe(false)
  await wrapper.get('[data-toggle-details]').trigger('click')
  await wrapper.get('[data-toggle-details]').trigger('click')
  expect(wrapper.get('[role=dialog]').find('[aria-label="Delete node"]').exists()).toBe(false)
})
