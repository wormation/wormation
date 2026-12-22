import { create } from '@bufbuild/protobuf'
import { EditorView } from '@codemirror/view'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { computed } from 'vue'
import { afterEach, expect, it, vi } from 'vitest'
import { flowClient } from '@/api/client'
import { confirmState, settleConfirm } from '@/composables/useConfirm'
import {
  ClearNodeDedupDataResponseSchema, CountNodeDedupDataResponseSchema, NodeTypeSchema,
} from '@/gen/wormation/v1/flow_pb'
import { mappingContext } from './fields/mapping'
import NodeConfigPanel from './NodeConfigPanel.vue'

vi.mock('@/api/client', () => ({
  flowClient: { countNodeDedupData: vi.fn(), clearNodeDedupData: vi.fn() },
  errorMessage: (error: Error) => error.message,
}))
enableAutoUnmount(afterEach)

it('applies the expanded Code mode and script together', async () => {
  const nodeType = create(NodeTypeSchema, { type: 'core.code', configSchemaJson: JSON.stringify({
    fields: [{ name: 'source', label: 'JavaScript', type: 'code', default: 'return items;' }],
  }) })
  const wrapper = mount(NodeConfigPanel, {
    props: { nodeId: 'code', nodeType, config: { mode: 'all', source: 'return items;', other: 1 } },
    global: { stubs: {
      Dialog: { props: ['open'], template: '<div v-if="open" role="dialog"><slot /></div>' },
      DialogContent: { template: '<div><slot /></div>' }, DialogTitle: true, DialogDescription: true,
    } },
  })
  async function click(text: string) {
    const button = wrapper.findAll('button').reverse().find(b => b.text() === text)
    if (!button) throw Error(`Missing ${text}`)
    await button.trigger('click')
  }
  await vi.waitFor(() => expect(wrapper.find('.cm-editor').exists()).toBe(true))
  for (const action of ['Cancel', 'Apply']) {
    await click('Expand editor')
    await vi.waitFor(() => expect(wrapper.find('[role=dialog] .cm-editor').exists()).toBe(true))
    await click('Each item')
    expect(wrapper.get('[role=dialog]').text()).toContain('Runs once per item')
    const view = EditorView.findFromDOM(wrapper.get<HTMLElement>('[role=dialog] .cm-editor').element)
    view?.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: 'return $json;' } })
    expect(wrapper.emitted('update:config')).toBeUndefined()
    await click(action)
  }
  expect(wrapper.emitted('update:config')).toEqual([[{ mode: 'each', source: 'return $json;', other: 1 }]])

  await click('Expand editor')
  await click('Apply')
  expect(wrapper.emitted('update:config')).toHaveLength(1)
})

async function panel() {
  const wrapper = mount(NodeConfigPanel, {
    props: { nodeId: 'original', config: { existing: true } },
    global: { stubs: {
      Dialog: { props: ['open'], template: '<div v-if="open" role="dialog"><slot /></div>' },
      DialogContent: { template: '<div><slot /></div>' }, DialogTitle: true, DialogDescription: true,
    } },
  })
  async function click(text: string) {
    const button = wrapper.findAll('button').find(b => b.text() === text)
    if (!button) throw new Error(`Missing ${text}`)
    await button.trigger('click')
  }
  await click('Edit as JSON')
  return { wrapper, click, inline: wrapper.get('textarea'), area: () => wrapper.get('[role=dialog] textarea') }
}

it.each(['{"pending":42}', '{"unfinished":'])('isolates pending text on blur and cancel: %s', async text => {
  const { wrapper, click, inline, area } = await panel()
  await inline.setValue(text)
  await inline.trigger('blur', { relatedTarget: wrapper.get('[data-expand-json]').element })
  await click('Expand editor')
  await area().setValue('{"discard":true}')
  await click('Cancel')
  expect(inline.element.value).toBe(text)
  await click('Expand editor')
  expect(area().attributes('aria-label')).toContain('Expanded')
  expect(wrapper.get<HTMLTextAreaElement>('[role=dialog] textarea').element.value).toBe(text)
  await area().setValue('[]')
  await click('Apply')
  expect(wrapper.get('[role=dialog] [role=alert]').text()).toContain('JSON object')
  expect(wrapper.emitted('update:config')).toBeUndefined()
  await area().setValue('{"custom":"{{ $json.id }}"}')
  await click('Apply')
  expect(wrapper.emitted('update:config')).toEqual([[{ custom: '{{ $json.id }}' }]])
})

it('does not emit for unchanged or invalidated drafts', async () => {
  const { wrapper, click, area } = await panel()
  await click('Expand editor')
  await click('Apply')
  await click('Expand editor')
  await area().setValue('{"pending":true}')
  await wrapper.setProps({ nodeId: 'new', config: { other: true } })
  expect(wrapper.find('[role=dialog]').exists()).toBe(false)
  await click('Expand editor')
  await wrapper.setProps({ readonly: true })
  expect(wrapper.find('[role=dialog]').exists()).toBe(false)
  expect(wrapper.find('[data-expand-json]').exists()).toBe(false)
  expect(wrapper.emitted('update:config')).toBeUndefined()
})

it('clears across-run data only after confirmation and hides the action for current-run nodes', async () => {
  vi.mocked(flowClient.countNodeDedupData).mockResolvedValue(
    create(CountNodeDedupDataResponseSchema, { liveKeys: 3n }),
  )
  vi.mocked(flowClient.clearNodeDedupData).mockResolvedValue(
    create(ClearNodeDedupDataResponseSchema, { deletedKeys: 4n }),
  )
  const nodeType = create(NodeTypeSchema, {
    type: 'core.deduplicate',
    configSchemaJson: JSON.stringify({ fields: [
      { name: 'scope', label: 'Scope', type: 'select', default: 'currentRun', options: [
        { value: 'currentRun', label: 'Current run' }, { value: 'acrossRuns', label: 'Across runs' },
        { value: 'valueChanges', label: 'Only when value changes' },
      ] },
      { name: 'key', label: 'Key expression', type: 'string', showIf: { scope: ['acrossRuns', 'valueChanges'] } },
      { name: 'ttlSeconds', label: 'Expiry (seconds, 0 = never)', type: 'number', default: 3600, showIf: { scope: ['acrossRuns'] } },
      { name: 'forwardFirst', label: 'Forward first value', type: 'boolean', default: false, showIf: { scope: ['valueChanges'] } },
    ] }),
  })
  const wrapper = mount(NodeConfigPanel, {
    props: { nodeId: 'suppress', nodeName: 'Suppress alerts', nodeType, config: { scope: 'currentRun' } },
    global: {
      provide: {
        [mappingContext]: computed(() => ({
          flowId: '11111111-1111-1111-1111-111111111111',
          flowName: 'Alert cleanup',
          tables: [],
          unconfiguredOutputs: [],
          unconfiguredInternal: [],
          mappedKeys: new Set<string>(),
        })),
      },
    },
  })
  async function click(text: string) {
    const button = wrapper.findAll('button').find(button => button.text() === text)
    if (!button) throw new Error(`Missing ${text}`)
    await button.trigger('click')
    await flushPromises()
  }
  expect(wrapper.findAll('button').some(button => button.text() === 'Clear data')).toBe(false)
  await wrapper.setProps({ config: { scope: 'acrossRuns', key: '{{ $json.alert }}' } })
  expect(wrapper.text()).toContain('Expiry starts')
  await wrapper.setProps({ config: { scope: 'acrossRuns', ttlSeconds: 0 } })
  expect(wrapper.text()).toContain('Returning to a previous value is a duplicate')
  expect(wrapper.text()).not.toContain('Forward first value')
  await click('Clear data')
  expect(flowClient.countNodeDedupData).toHaveBeenCalledWith({
    flowId: '11111111-1111-1111-1111-111111111111',
    nodeId: 'suppress',
  })
  expect(confirmState.title).toBe('Clear Remove Duplicates data?')
  expect(confirmState.message).toContain('3 live keys')
  expect(confirmState.message).toContain('Suppress alerts')
  expect(confirmState.message).toContain('Alert cleanup')
  expect(confirmState.message).toContain('process items again')
  expect(flowClient.clearNodeDedupData).not.toHaveBeenCalled()
  settleConfirm(false)
  await flushPromises()
  expect(flowClient.clearNodeDedupData).not.toHaveBeenCalled()
  await wrapper.setProps({ config: { scope: 'valueChanges', key: '{{ $json.ip }}' } })
  expect(wrapper.text()).toContain('Forward first value')
  expect(wrapper.text()).toContain('Key expression')
  expect(wrapper.text()).not.toContain('Expiry (seconds')
  await click('Clear data')
  settleConfirm(true)
  await flushPromises()
  expect(flowClient.clearNodeDedupData).toHaveBeenCalledWith({
    flowId: '11111111-1111-1111-1111-111111111111',
    nodeId: 'suppress',
  })
  expect(wrapper.emitted('update:config')).toBeUndefined()
  await wrapper.setProps({ readonly: true })
  expect(wrapper.findAll('button').some(button => button.text() === 'Clear data')).toBe(false)
})
