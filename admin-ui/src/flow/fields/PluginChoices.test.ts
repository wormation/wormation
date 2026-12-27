import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, it, vi } from 'vitest'
import { pluginClient } from '@/api/client'
import { LookupPluginChoicesResponseSchema, type LookupPluginChoicesResponse } from '@/gen/wormation/v1/plugin_pb'
import type { Field } from '../schema'
import PluginChoices from './PluginChoices.vue'

vi.mock('@/api/client', () => ({
  pluginClient: { lookupPluginChoices: vi.fn() },
  errorMessage: () => 'Check lookup approval.',
}))
const lookup = vi.mocked(pluginClient.lookupPluginChoices)
const field: Field = {
  type: 'string', name: 'id', label: 'Patch', lookup: 'declared', lookupPublicHost: 'feeds.example',
  lookupParents: [{ name: 'version', label: 'Version', optional: false }],
}
const props = {
  field, revision: 1, flowId: 'flow', kind: 'tenantpkg.test',
  visibleFields: [{ name: 'version', label: 'Version', type: 'string' } satisfies Field, field],
  config: { version: '1', id: 'manual' },
}
const result = (value: string) => create(LookupPluginChoicesResponseSchema, {
  choices: [{ value, label: `Choice ${value}` }],
})

afterEach(() => {
  lookup.mockReset()
  vi.useRealTimers()
})

it('submits public searches explicitly and ignores late responses', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  let finish: (page: LookupPluginChoicesResponse) => void = () => {}
  lookup.mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
    .mockResolvedValueOnce(result('new'))
  const wrapper = mount(PluginChoices, { props })
  expect(lookup).not.toHaveBeenCalled()
  await wrapper.get('button').trigger('click')
  const input = wrapper.get('input')
  await input.setValue('find')
  await vi.advanceTimersByTimeAsync(500)
  expect(lookup).toHaveBeenCalledTimes(1)
  await input.trigger('keydown.enter')
  await flushPromises()
  expect(lookup).toHaveBeenCalledTimes(2)
  expect(lookup.mock.calls[1]?.[0]).toMatchObject({ search: 'find', credentialId: '', parents: { version: '1' } })
  finish(result('old'))
  await flushPromises()
  expect(wrapper.text()).toContain('Choice new')
  expect(wrapper.text()).not.toContain('Choice old')
  expect(wrapper.emitted('pick')).toBeUndefined()
  await wrapper.get('button.break-all').trigger('click')
  expect(wrapper.emitted('pick')).toEqual([['new']])
})

it('preserves manual values on denial, changed parents and expression parents', async () => {
  lookup.mockRejectedValueOnce(new Error())
  const wrapper = mount(PluginChoices, { props })
  await wrapper.get('button').trigger('click')
  await flushPromises()
  expect(wrapper.get('[role=alert]').text()).toContain('approval')
  await wrapper.setProps({ config: { id: 'manual', version: '2' } })
  expect(wrapper.text()).toContain('Check this value')
  await wrapper.setProps({ config: { id: 'manual', version: '{{ $json.version }}' } })
  expect(wrapper.text()).toContain('literal value')
  expect(wrapper.find('button').exists()).toBe(false)
  expect(lookup).toHaveBeenCalledTimes(1)
  expect(wrapper.emitted('pick')).toBeUndefined()
})

it('requires a connection for existing declarations', () => {
  const wrapper = mount(PluginChoices, { props: { ...props, field: { ...field, lookupPublicHost: undefined } } })
  expect(wrapper.text()).toContain('Select a saved connection')
  expect(wrapper.find('button').exists()).toBe(false)
})
