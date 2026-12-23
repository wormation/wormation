// @vitest-environment jsdom
import { create } from '@bufbuild/protobuf'
import { flushPromises, mount, RouterLinkStub } from '@vue/test-utils'
import { expect, it, vi } from 'vitest'
import { flowClient } from '@/api/client'
import { ListNativeReferencesResponseSchema } from '@/gen/wormation/v1/flow_pb'
import NativeReferences from './NativeReferences.vue'

vi.mock('@/api/client', () => ({
  flowClient: { listNativeReferences: vi.fn() },
  errorMessage: () => 'Unavailable',
}))

it('pages past empty results and links only editable drafts to node details', async () => {
  const rpc = vi.mocked(flowClient.listNativeReferences)
  rpc.mockResolvedValueOnce(create(ListNativeReferencesResponseSchema, { documents: 32, nextCursor: 'more' }))
    .mockResolvedValueOnce(create(ListNativeReferencesResponseSchema, {
      documents: 2,
      references: ['draft', 'published'].map(source => ({
        source, objectId: 'flow1', nodeId: 'step', editable: source === 'draft',
        kind: 'integration.googleCalendar', behavior: 1, implicit: true, status: 'blocked',
      })),
    }))
  const view = mount(NativeReferences, {
    global: { stubs: { RouterLink: RouterLinkStub, Dialog: true, DialogContent: true,
      DialogTitle: true, DialogDescription: true, DialogHeader: true }, renderStubDefaultSlot: true },
  })
  expect(rpc).not.toHaveBeenCalled()
  await view.get('button').trigger('click')
  await flushPromises()
  expect(rpc.mock.calls[1]?.[0]).toEqual({ cursor: 'more' })
  expect(view.text()).toContain('34 documents')
  expect(view.text()).toContain('2 blockers')
  expect(view.text()).toContain('v1 (implicit)')
  expect(view.findAllComponents(RouterLinkStub)).toHaveLength(1)
  expect(view.getComponent(RouterLinkStub).props('to')).toEqual({
    name: 'flow', params: { id: 'flow1' }, query: { focusNode: 'step' },
  })
  view.unmount()
})

it('marks a failed page incomplete and starts a fresh count on retry', async () => {
  const rpc = vi.mocked(flowClient.listNativeReferences)
  rpc.mockResolvedValueOnce(create(ListNativeReferencesResponseSchema, { documents: 32, nextCursor: 'next' }))
    .mockRejectedValueOnce(new Error('offline'))
    .mockResolvedValueOnce(create(ListNativeReferencesResponseSchema, { documents: 3 }))
  const view = mount(NativeReferences, {
    global: { stubs: { Dialog: true, DialogContent: true,
      DialogTitle: true, DialogDescription: true, DialogHeader: true }, renderStubDefaultSlot: true },
  })
  await view.get('button').trigger('click')
  await flushPromises()
  expect(view.get('[role="alert"]').text()).toContain('Scan incomplete')
  expect(view.get('[role="status"]').text()).toContain('Scan stopped')
  await view.findAll('button').find(button => button.text() === 'Scan again')?.trigger('click')
  await flushPromises()
  expect(rpc.mock.calls.at(-1)?.[0]).toEqual({ cursor: '' })
  expect(view.get('[role="status"]').text()).toContain('Scan complete · 3 documents')
  expect(view.find('[role="alert"]').exists()).toBe(false)
  view.unmount()
})
