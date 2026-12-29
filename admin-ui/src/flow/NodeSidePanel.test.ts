import { create } from '@bufbuild/protobuf'
import { EditorView } from '@codemirror/view'
import { enableAutoUnmount, mount } from '@vue/test-utils'
import { defineComponent, inject, nextTick, ref, watch } from 'vue'
import { afterEach, expect, it, vi } from 'vitest'
import { NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import { NodeRunStateSchema } from '@/gen/wormation/v1/run_pb'
import { expressionRunFields } from './dataMapping'
import { mappingContext } from './fields/mapping'
import ExecutionError from './ExecutionError.vue'
import NodeSidePanel from './NodeSidePanel.vue'
import RunDataPanel from './RunDataPanel.vue'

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

it('shows plugin compilation as a status and preserves a subsequent run failure', async () => {
  const wrapper = panel()
  const error = 'Waiting for plugin shop to compile: Compiling the component with Wasmtime and loading node descriptors.'
  const state = create(NodeRunStateSchema, {
    nodeId: 'original', status: 'waiting', retryAt: '2026-12-29T10:00:00Z', error,
  })
  await wrapper.setProps({
    nodeType: create(NodeTypeSchema, { type: 'devlink.shop.lookup' }),
    runId: 'run', outputs: [{ value: 'latest', label: 'Test', runId: 'run', version: 'run', state }],
  })
  expect(wrapper.get('[data-slot="alert"][role="status"]').text()).toBe(error)
  expect(wrapper.text()).not.toContain('failed')
  expect(wrapper.findComponent(ExecutionError).exists()).toBe(false)

  await wrapper.setProps({ runError: 'Failed to compile plugin shop' })
  expect(wrapper.getComponent(ExecutionError).text()).toContain('Failed to compile plugin shop')
  expect(wrapper.text()).not.toContain('Last attempt failed')
  expect(wrapper.text()).not.toContain(error)
})

it('still reports a failed attempt while waiting to retry', async () => {
  const wrapper = panel()
  const state = create(NodeRunStateSchema, {
    nodeId: 'original', status: 'waiting', attempts: 1, retryAt: '2026-12-29T10:00:00Z', error: 'Request timed out',
  })
  await wrapper.setProps({
    outputs: [{ value: 'latest', label: 'Test', runId: 'run', version: 'run', state }],
  })
  expect(wrapper.text()).toContain('Attempt 1 failed. Retrying at')
  expect(wrapper.getComponent(ExecutionError).text()).toContain('Request timed out')
})

it('links a failed Code test to its line until the script changes', async () => {
  const wrapper = panel()
  const failed = (runId: string) => ({
    value: 'latest' as const, label: 'Test', runId, version: runId,
    state: create(NodeRunStateSchema, {
      nodeId: 'code', status: 'failed', error: 'Error: x (unknown at :2:7)\n    at <main> (unknown at :2:7)',
    }),
  })
  const button = (text: string) => wrapper.findAll('button').find(b => b.text() === text)
  const config = { mode: 'all', source: "const a = 1;\nthrow Error('x');" }
  await wrapper.setProps({
    nodeId: 'code', config, inputSources: [{ id: 'start', label: 'Start' }], runId: 'earlier', outputs: [failed('earlier')],
    nodeType: create(NodeTypeSchema, { type: 'core.code', configSchemaJson: JSON.stringify({
      fields: [{ name: 'source', label: 'JavaScript', type: 'code' }],
    }) }),
  })
  expect(wrapper.text()).toContain('Error: x')
  expect(button('Go to line 2')).toBeUndefined()

  await button('Test this node')?.trigger('click')
  expect(wrapper.emitted('run')).toEqual([['test']])
  await wrapper.setProps({ runId: 'tested', outputs: [failed('tested')] })
  await vi.waitFor(() => { expect(wrapper.find('.cm-editor').exists()).toBe(true) })
  await button('Go to line 2')?.trigger('click')
  const view = EditorView.findFromDOM(wrapper.get<HTMLElement>('.cm-editor').element)
  await vi.waitFor(() => { expect(view?.state.selection.main.head).toBe(13) })

  await wrapper.setProps({ config: { ...config, source: 'return items;' } })
  expect(button('Go to line 2')).toBeUndefined()
  await wrapper.setProps({ config, runId: 'later', outputs: [failed('later')] })
  expect(button('Go to line 2')).toBeUndefined()
})

it('keeps pinned input loaded while the draft changes', async () => {
  const wrapper = panel()
  const pinned = (name: string) => [{
    value: 'pinned' as const, label: 'Pinned', version: 'pinned',
    sources: [{ nodeId: 'start', port: 'main', toPort: 'main', items: [{ [name]: 1 }] }],
  }]
  await wrapper.setProps({ inputSources: [{ id: 'start', label: 'Start' }], inputs: pinned('first') })
  const data = wrapper.findComponent(RunDataPanel)
  const loaded = data.props('localSources')
  await wrapper.setProps({ config: { changed: true }, inputs: pinned('first') })
  expect(data.props('localSources')).toBe(loaded)
  await wrapper.setProps({ inputs: pinned('second') })
  expect(data.props('localSources')).not.toBe(loaded)
})

it('replaces the suggested fields only when they differ, not on every edit', async () => {
  const replaced = vi.fn()
  const context = (type: string) => ({
    flowId: 'flow', tables: [], unconfiguredOutputs: [], unconfiguredInternal: [], mappedKeys: new Set<string>(),
    resultFields: [{ path: ['decision', 'answer'], type }],
  })
  const mapping = ref(context('boolean'))
  mount(NodeSidePanel, {
    props: {
      nodeId: 'original', config: {}, maxWidth: 850,
      inputs: [], outputs: [], inputSources: [], inputTriggers: [], upstreamNodes: [], triggerFields: [],
    },
    global: {
      provide: { [mappingContext as symbol]: mapping },
      stubs: {
        NodeConfigPanel: defineComponent({
          setup() {
            const fields = inject(expressionRunFields)
            watch(() => fields?.value, value => replaced(value?.map(field => field.type)))
            return () => null
          },
        }),
      },
    },
  })
  mapping.value = context('boolean')
  await nextTick()
  expect(replaced).not.toHaveBeenCalled()
  mapping.value = context('string')
  await nextTick()
  expect(replaced).toHaveBeenCalledExactlyOnceWith(['string'])
})

it('keeps its state when the node ID changes', async () => {
  const wrapper = panel()
  await wrapper.setProps({ panelKey: 'original' })
  await wrapper.get('[data-toggle-details]').trigger('click')
  const change = () => wrapper.get('button[aria-label="Change node ID…"]')
  await change().trigger('click')
  expect(wrapper.emitted('change-id')).toHaveLength(1)
  await wrapper.setProps({ nodeId: 'renamed' })
  expect(wrapper.get('[role=dialog]').text()).toContain("$('renamed')")
  await wrapper.setProps({ idProblem: 'Wait until the run ends to change the ID.' })
  expect(change().attributes('disabled')).toBeDefined()
  expect(wrapper.text()).toContain('Wait until the run ends to change the ID.')
  await wrapper.setProps({ readonly: true })
  expect(wrapper.find('button[aria-label="Change node ID…"]').exists()).toBe(false)
  expect(wrapper.text()).toContain('renamed')
})
