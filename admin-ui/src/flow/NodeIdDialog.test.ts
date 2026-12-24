import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'

import { flowClient } from '@/api/client'
import { FlowSchema, ReviewNodeRenameResponseSchema } from '@/gen/wormation/v1/flow_pb'
import NodeIdDialog from './NodeIdDialog.vue'

vi.mock('@/api/client', () => ({
  flowClient: { reviewNodeRename: vi.fn() },
  errorMessage: (error: unknown) => error instanceof Error ? error.message : String(error),
}))
enableAutoUnmount(afterEach)
beforeEach(() => { vi.useFakeTimers(); vi.mocked(flowClient.reviewNodeRename).mockReset() })
afterEach(() => vi.useRealTimers())

const draft = create(FlowSchema, { id: 'flow', nodes: [
  { id: 'http1', type: 'core.http' }, { id: 'set1', type: 'core.set', name: 'Prepare' },
] })
const changed = create(FlowSchema, { id: 'flow', nodes: [{ id: 'call', type: 'core.http' }] })
const response = create(ReviewNodeRenameResponseSchema, {
  flow: changed, connections: 1, updated: [{ nodeId: 'set1', field: 'value' }],
  check: [{ nodeId: 'set1', field: 'approvalNodeId' }], warnings: ['The webhook URL stays the same.'],
})

function dialog() {
  const wrapper = mount(NodeIdDialog, {
    props: { nodeId: 'http1', draft, revision: '1' },
    global: { stubs: {
      Dialog: { template: '<div><slot /></div>' }, DialogContent: { template: '<div><slot /></div>' },
      DialogHeader: { template: '<div><slot /></div>' }, DialogTitle: { template: '<h2><slot /></h2>' },
      DialogDescription: { template: '<p><slot /></p>' },
    } },
  })
  return { wrapper, submit: () => wrapper.get('button[type=submit]') }
}
async function settle() {
  await vi.advanceTimersByTimeAsync(300)
  await flushPromises()
}

it('reviews references before applying the new ID', async () => {
  vi.mocked(flowClient.reviewNodeRename).mockResolvedValue(response)
  const { wrapper, submit } = dialog()
  expect(submit().attributes('disabled')).toBeDefined()
  await wrapper.get('input').setValue('call')
  await settle()
  expect(wrapper.text()).toContain('Updates 1 connection and 1 field.')
  expect(wrapper.text()).toContain('Prepare · approvalNodeId')
  expect(wrapper.text()).toContain('The webhook URL stays the same.')
  await wrapper.get('form').trigger('submit')
  expect(wrapper.emitted('apply')).toEqual([[changed, 'call']])
})

it('explains an invalid ID without asking the server', async () => {
  const { wrapper, submit } = dialog()
  await wrapper.get('input').setValue('set1')
  await settle()
  expect(wrapper.get('[role=alert]').text()).toBe('Another node already uses set1.')
  expect(submit().attributes('disabled')).toBeDefined()
  expect(flowClient.reviewNodeRename).not.toHaveBeenCalled()
})

it('keeps the ID and reviews again when the draft changes', async () => {
  vi.mocked(flowClient.reviewNodeRename).mockResolvedValue(response)
  const { wrapper, submit } = dialog()
  await wrapper.get('input').setValue('call')
  await settle()
  await wrapper.setProps({ revision: '2' })
  expect(submit().attributes('disabled')).toBeDefined()
  await wrapper.get('form').trigger('submit')
  expect(wrapper.emitted('apply')).toBeUndefined()
  await settle()
  expect(wrapper.get('input').element.value).toBe('call')
  expect(flowClient.reviewNodeRename).toHaveBeenCalledTimes(2)
  expect(submit().attributes('disabled')).toBeUndefined()
  await wrapper.setProps({ blocked: 'Wait until the run ends to change the ID.' })
  expect(submit().attributes('disabled')).toBeDefined()
})

it('shows a server error', async () => {
  vi.mocked(flowClient.reviewNodeRename).mockRejectedValue(new Error('flow not found'))
  const { wrapper, submit } = dialog()
  await wrapper.get('input').setValue('call')
  await settle()
  expect(wrapper.get('[role=alert]').text()).toBe('flow not found')
  expect(submit().attributes('disabled')).toBeDefined()
})
