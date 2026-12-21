// @vitest-environment jsdom
import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, expect, it, vi } from 'vitest'
import { ListRunLogsResponseSchema, type ListRunLogsResponse } from '@/gen/wormation/v1/run_pb'
import RunLogsPanel from './RunLogsPanel.vue'

const list = vi.hoisted(() => vi.fn<() => Promise<ListRunLogsResponse>>())
vi.mock('@/api/client', () => ({ runClient: { listRunLogs: list } }))

const props = {
  revision: 'active', runId: 'original', inspectable: new Set(['review']),
  emptyMessage: 'Waiting for Log',
}
const result = create(ListRunLogsResponseSchema, {
  entries: [{
    name: 'Needs review', nodeId: 'review', total: 500, availability: 'retained',
    summary: {
      matched: 2, level: 'warning',
      examples: [{ itemIndex: 36, message: '<b>Missing postcode</b>' }, { itemIndex: 480, message: 'Tax region' }],
    },
  }],
  nextCursor: 'older',
})

beforeEach(() => list.mockReset())

it('explains count-only entries and only offers upgrades for eligible draft nodes', async () => {
  list.mockResolvedValue(create(ListRunLogsResponseSchema, {
    entries: [
      { nodeId: 'review', name: 'Log', total: 20, availability: 'legacy' },
      { nodeId: 'counts', name: 'Counts', total: 20, availability: 'retained', summary: { matched: 20, level: 'info' } },
    ],
  }))
  const panel = mount(RunLogsPanel, { props })
  await flushPromises()
  expect(panel.text()).toContain('only item counts')
  expect(panel.text()).toContain('No message was configured')
  expect(panel.text()).not.toContain('Preview upgrade')
  await panel.setProps({ upgradeable: new Set(['review']) })
  await panel.get('li div button').trigger('click')
  expect(panel.emitted('upgrade')).toEqual([['review']])
  expect(panel.emitted('inspect')).toBeUndefined()
  panel.unmount()
})

it('marks truncated and omitted examples and separates zero matches from skipped nodes', async () => {
  list.mockResolvedValue(create(ListRunLogsResponseSchema, {
    entries: [
      { nodeId: 'none', name: 'No match', total: 500, summary: {} },
      {
        nodeId: 'review', name: 'Review', total: 100000,
        summary: {
          level: 'warning', matched: 42, unevaluated: 1,
          examples: Array.from({ length: 10 }, (_, itemIndex) => ({ itemIndex, message: '🍎', truncated: true })),
        },
      },
    ],
  }))
  const panel = mount(RunLogsPanel, { props })
  await flushPromises()
  const rows = panel.findAll('li')
  expect(rows[0].text()).toContain('0 of 500 matched')
  expect(rows[0].text()).not.toContain('warning')
  expect(rows[1].text()).toContain('1 unevaluated')
  expect(rows[1].text()).toContain('🍎… (truncated)')
  expect(rows[1].text()).toContain('Showing 10 of 42 matches')
  panel.unmount()
})

it('keeps messages as text, inspects original indices and pages without requesting items', async () => {
  list.mockResolvedValueOnce(result).mockResolvedValueOnce(create(ListRunLogsResponseSchema))
  const panel = mount(RunLogsPanel, { props })
  await flushPromises()
  expect(panel.text()).toContain('<b>Missing postcode</b>')
  expect(panel.find('b').exists()).toBe(false)
  expect(panel.text()).not.toContain('Tax region')
  await panel.get('button[aria-expanded]').trigger('click')
  await panel.get('[aria-label="Inspect item 481"]').trigger('click')
  expect(panel.emitted('inspect')).toEqual([['review', 480]])
  await panel.get('button').trigger('click')
  expect(list).toHaveBeenLastCalledWith(expect.objectContaining({ cursor: 'older' }), expect.anything())
  panel.unmount()
})

it('ignores a late response from another run and clears discarded messages', async () => {
  let resolveOld: () => void = () => { throw new Error('Missing request') }
  const old = new Promise<ListRunLogsResponse>(resolve => { resolveOld = () => resolve(result) })
  list.mockReturnValueOnce(old).mockResolvedValueOnce(create(ListRunLogsResponseSchema))
    .mockResolvedValueOnce(result).mockResolvedValueOnce(create(ListRunLogsResponseSchema))
  const panel = mount(RunLogsPanel, { props })
  await panel.setProps({ runId: 'new' })
  resolveOld()
  await flushPromises()
  expect(panel.text()).not.toContain('Missing postcode')
  await panel.setProps({ revision: 'log completed' })
  await flushPromises()
  expect(panel.text()).toContain('Missing postcode')
  await panel.setProps({ discarded: true })
  expect(panel.text()).not.toContain('Missing postcode')
  expect(panel.text()).toContain('discarded')
  panel.unmount()
})

it('retries failed reads and filters across the run', async () => {
  list.mockRejectedValueOnce(new Error('offline')).mockResolvedValue(result)
  const panel = mount(RunLogsPanel, { props })
  await flushPromises()
  await panel.get('[role=alert] button').trigger('click')
  await flushPromises()
  expect(panel.text()).toContain('2 of 500 matched')
  await panel.get('select').setValue('warning')
  expect(list).toHaveBeenLastCalledWith(expect.objectContaining({ level: 'warning', cursor: '' }), expect.anything())
  panel.unmount()
})
