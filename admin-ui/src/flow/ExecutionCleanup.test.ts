import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, test, vi } from 'vitest'

import { runClient } from '@/api/client'
import { confirmState, settleConfirm } from '@/composables/useConfirm'
import { CleanUpExecutionsResponseSchema, PreviewExecutionCleanupResponseSchema } from '@/gen/wormation/v1/run_pb'
import ExecutionCleanup from './ExecutionCleanup.vue'

vi.mock('@/api/client', () => ({
  runClient: { previewExecutionCleanup: vi.fn(), cleanUpExecutions: vi.fn() },
  errorMessage: (error: Error) => error.message,
}))

enableAutoUnmount(afterEach)
afterEach(() => vi.resetAllMocks())

const preview = create(PreviewExecutionCleanupResponseSchema, {
  name: 'Orders', more: true,
  review: {
    flowId: 'flow',
    runs: [{ id: 'expired', status: 'failed', createdAt: '2026-01-03T02:03:04Z' }],
  },
})

async function open(result = preview) {
  vi.mocked(runClient.previewExecutionCleanup).mockResolvedValueOnce(result)
  const dialog = mount(ExecutionCleanup, {
    props: { flowId: 'flow' },
    global: { renderStubDefaultSlot: true, stubs: { DialogContent: true } },
  })
  async function click(label: string) {
    const button = dialog.findAll('button').find(b => b.text() === label)
    if (!button) throw new Error(`Missing ${label}`)
    await button.trigger('click')
    await flushPromises()
  }
  await click('Clean up executions')
  return { dialog, click }
}

test('review names the flow, outcome and exact run; cancelling never writes', async () => {
  const { dialog, click } = await open()
  expect(dialog.text()).toContain('Orders')
  expect(dialog.text()).toContain('expired')
  expect(dialog.text()).toContain('failed')
  expect(dialog.text()).toContain('ignores retention settings')
  expect(dialog.text()).toContain('Review the next batch')
  await click('Delete 1 snapshot')
  expect(confirmState.open).toBe(true)
  expect(confirmState.title).toContain('1 execution snapshot')
  expect(confirmState.message).toContain('Orders')
  expect(confirmState.message).toContain('overrides retention')
  settleConfirm(false)
  await flushPromises()
  await click('Cancel')
  expect(runClient.cleanUpExecutions).not.toHaveBeenCalled()
})

test('confirm once and tell the parent which snapshots to clear', async () => {
  vi.mocked(runClient.cleanUpExecutions).mockResolvedValueOnce(create(CleanUpExecutionsResponseSchema, { deleted: 1 }))
  const { dialog, click } = await open()
  await click('Delete 1 snapshot')
  expect(runClient.cleanUpExecutions).not.toHaveBeenCalled()
  settleConfirm(true)
  await flushPromises()
  expect(runClient.cleanUpExecutions).toHaveBeenCalledExactlyOnceWith({ review: preview.review, confirm: true, ignoreRetention: true })
  expect(dialog.emitted('deleted')).toEqual([[['expired']]])
  expect(runClient.previewExecutionCleanup).toHaveBeenCalledTimes(1)
})

test('discard stale batches and require a new review', async () => {
  vi.mocked(runClient.cleanUpExecutions).mockRejectedValueOnce(new Error('Execution history changed'))
  const { dialog, click } = await open()
  await click('Delete 1 snapshot')
  settleConfirm(true)
  await flushPromises()
  expect(dialog.text()).toContain('Execution history changed')
  expect(dialog.text()).not.toContain('Delete 1 snapshot')
  vi.mocked(runClient.previewExecutionCleanup).mockResolvedValueOnce(create(PreviewExecutionCleanupResponseSchema, {
    review: { flowId: 'flow' },
  }))
  await click('Preview again')
  expect(dialog.text()).toContain('No completed execution snapshots')
  expect(runClient.cleanUpExecutions).toHaveBeenCalledTimes(1)
  expect(dialog.emitted('deleted')).toBeUndefined()
})

test('changing flows while confirmation is open invalidates the request', async () => {
  const { dialog, click } = await open()
  await click('Delete 1 snapshot')
  await dialog.setProps({ flowId: 'different' })
  settleConfirm(true)
  await flushPromises()
  expect(runClient.cleanUpExecutions).not.toHaveBeenCalled()
})
