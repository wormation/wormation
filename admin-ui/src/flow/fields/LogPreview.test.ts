// @vitest-environment jsdom
import { create } from '@bufbuild/protobuf'
import { mount } from '@vue/test-utils'
import { expect, it, vi } from 'vitest'
import { shallowRef } from 'vue'
import { PreviewLogResponseSchema, type PreviewLogResponse } from '@/gen/wormation/v1/run_pb'
import { expressionInputPage } from '../dataMapping'
import LogPreview from './LogPreview.vue'

const preview = vi.hoisted(() => vi.fn<() => Promise<PreviewLogResponse>>())
vi.mock('@/api/client', () => ({ runClient: { previewLog: preview } }))

it('previews just the selected sample, preserving its offset and ignoring late results', async () => {
  vi.useFakeTimers()
  const page = shallowRef({
    nodeId: 'review', sourceNodeId: 'start', sourcePort: 'main', label: 'Start',
    offset: 20, items: [{ id: 'A' }, { id: 'B' }],
  })
  let resolveFirst: (value: PreviewLogResponse) => void = () => { throw new Error('Missing request') }
  preview.mockReturnValueOnce(new Promise(resolve => { resolveFirst = resolve }))
    .mockResolvedValueOnce(create(PreviewLogResponseSchema, { summary: { matched: 1, examples: [{ message: 'Order B' }] } }))
    .mockResolvedValueOnce(create(PreviewLogResponseSchema, { summary: {} }))
  const panel = mount(LogPreview, {
    props: { config: { message: 'Order {{ $json.id }}' }, nodeId: 'review' },
    global: { provide: { [expressionInputPage]: page } },
  })
  try {
    await vi.advanceTimersByTimeAsync(250)
    await panel.get('select').setValue('1')
    await vi.advanceTimersByTimeAsync(250)
    expect(preview).toHaveBeenLastCalledWith(expect.objectContaining({
      itemIndex: 21, itemJson: '{"id":"B"}',
    }), expect.anything())
    resolveFirst(create(PreviewLogResponseSchema, { summary: { matched: 1, message: 'Old' } }))
    await vi.advanceTimersByTimeAsync(0)
    expect(panel.get('[role=status]').text()).toBe('Matches · Order B')
    await panel.get('select').setValue('0')
    await vi.advanceTimersByTimeAsync(250)
    expect(panel.get('[role=status]').text()).toBe('No match')
  } finally {
    panel.unmount()
    vi.useRealTimers()
  }
})
