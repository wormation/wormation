// @vitest-environment jsdom
import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, test, vi } from 'vitest'
import { assistantClient } from '@/api/client'
import { ApplyProposalResponseSchema, AssistantPurpose, ChatResponseSchema } from '@/gen/wormation/v1/assistant_pb'
import { FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { assistantDraft } from './assistant'
import AssistantPanel from './AssistantPanel.vue'

vi.mock('@/api/client', () => ({
  assistantClient: { chat: vi.fn(), applyProposal: vi.fn() },
  errorMessage: (error: Error) => error.message,
}))
enableAutoUnmount(afterEach)

async function review(legacy = false) {
  const draft = (id: number) => create(FlowSchema, {
    id: 'flow', nodes: [{ id: 'start', type: 'trigger.start', pinDataJson: JSON.stringify({ main: [{ id }] }) }],
  })
  let local = draft(1)
  const applyDraft = vi.fn(() => true)
  const sent = assistantDraft(local, AssistantPurpose.EDIT)
  const preview = { ...sent, name: 'Updated' }
  const pinMapping = legacy ? undefined : { entries: [{ originalId: 'start', currentId: 'start' }] }
  vi.mocked(assistantClient.chat).mockImplementationOnce(async function* () {
    yield create(ChatResponseSchema, { status: 'succeeded', jobId: 'job', proposal: preview, pinMapping })
  })
  const apply = vi.mocked(assistantClient.applyProposal).mockReset()
  const container = { template: '<div><slot /></div>' }
  const wrapper = mount(AssistantPanel, {
    props: { open: true, context: {
      draft: () => local, applyDraft, pinPorts: () => ['main'],
      entry: { purpose: AssistantPurpose.EDIT, prompt: 'Rename' },
    } },
    global: { stubs: {
      Sheet: container, SheetContent: container, SheetHeader: container, SheetDescription: container,
      SheetTitle: container, SimpleSelect: true,
    } },
  })
  await wrapper.get('form').trigger('submit')
  await flushPromises()
  const button = wrapper.findAll('button').find(b => b.text() === 'Apply to draft')
  return {
    wrapper, button, apply, applyDraft, sent, change: () => { local = draft(2) },
    result: create(ApplyProposalResponseSchema, { draft: preview, pinMapping }),
  }
}

test('a pinned proposal from an older server cannot be applied', async () => {
  const { wrapper, button } = await review(true)
  expect(wrapper.get('[role=alert]').text()).toContain('Update the server')
  expect(button).toBeUndefined()
})

test('a pin-only change invalidates the proposal before submitting Apply', async () => {
  const { wrapper, button, apply, change } = await review()
  change()
  await button?.trigger('click')
  expect(wrapper.get('[role=alert]').text()).toContain('fresh proposal')
  expect(apply).not.toHaveBeenCalled()
})

test('Apply sends the compact draft and never overwrites a pin changed in flight', async () => {
  const { wrapper, button, apply, applyDraft, change, sent, result } = await review()
  apply.mockImplementationOnce(async () => {
    change()
    return result
  })
  await button?.trigger('click')
  await flushPromises()
  expect(apply.mock.lastCall?.[0]).toEqual({ jobId: 'job', draft: sent })
  expect(wrapper.get('[role=alert]').text()).toContain('fresh proposal')
  expect(applyDraft).not.toHaveBeenCalled()
})

test('closing the panel cancels Apply even when a late response arrives', async () => {
  const { wrapper, button, apply, applyDraft, result } = await review()
  apply.mockImplementationOnce(async () => {
    await wrapper.setProps({ open: false })
    return result
  })
  await button?.trigger('click')
  await flushPromises()
  expect(apply.mock.lastCall?.[1]?.signal?.aborted).toBe(true)
  expect(applyDraft).not.toHaveBeenCalled()
})
