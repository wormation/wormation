import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, it, vi } from 'vitest'
import { flowClient } from '@/api/client'
import {
  ApplyBuiltInUpgradeResponseSchema, ListNodeUpdatesResponseSchema, NodeUpdateSource, NodeUpdateState,
  ReviewBuiltInUpgradeResponseSchema,
} from '@/gen/wormation/v1/flow_pb'
import BuiltInUpgradeAssistant from './BuiltInUpgradeAssistant.vue'

vi.mock('@/api/client', () => ({
  flowClient: { listNodeUpdates: vi.fn(), reviewBuiltInUpgrade: vi.fn(), applyBuiltInUpgrade: vi.fn() },
  errorMessage: String,
}))

afterEach(() => vi.resetAllMocks())

function click(name: string) {
  const button = Array.from(document.querySelectorAll('button')).find(b => b.textContent?.trim().startsWith(name))
  if (!button) throw new Error(`Missing ${name}`)
  button.click()
}

const node = { id: 'step', name: 'Log', currentVersion: '1', availableVersion: '3' }
const checkboxes = () => document.querySelectorAll<HTMLInputElement>('input[type=checkbox]')

it('skips incomplete reviews and stops between saves without replaying approvals', async () => {
  const flows = ['one', 'two', 'three'].map(id => ({ id, name: id, draftVersion: 4n, nodes: [node] }))
  vi.mocked(flowClient.listNodeUpdates).mockResolvedValue(create(ListNodeUpdatesResponseSchema, { flows }))
  vi.mocked(flowClient.reviewBuiltInUpgrade)
    .mockResolvedValueOnce(create(ReviewBuiltInUpgradeResponseSchema, { review: 'missing change' }))
    .mockResolvedValue(create(ReviewBuiltInUpgradeResponseSchema, { review: 'digest', changes: { step: 'Remove payloads' } }))
  let finish: () => void = () => { throw new Error('Save did not start') }
  vi.mocked(flowClient.applyBuiltInUpgrade).mockImplementation(() => new Promise(resolve => {
    finish = () => resolve(create(ApplyBuiltInUpgradeResponseSchema, { draftVersion: 5n }))
  }))
  const view = mount(BuiltInUpgradeAssistant, { props: { search: 'Log' } })
  try {
    await flushPromises()
    expect(vi.mocked(flowClient.listNodeUpdates).mock.calls[0]?.[0]).toMatchObject({
      source: NodeUpdateSource.BUILT_IN, state: NodeUpdateState.UPDATE_AVAILABLE, limit: 25, search: 'Log',
    })
    checkboxes()[0]?.click()
    await flushPromises()
    click('Prepare migrations (3)')
    await flushPromises()
    expect(flowClient.applyBuiltInUpgrade).not.toHaveBeenCalled()
    expect(document.body.textContent).toContain('Incomplete review')
    click('Apply to selected drafts (2)')
    await flushPromises()
    click('Stop after this draft')
    finish()
    await flushPromises()
    expect(flowClient.applyBuiltInUpgrade).toHaveBeenCalledTimes(1)
    expect(vi.mocked(flowClient.applyBuiltInUpgrade).mock.calls[0]?.[0]).toEqual({
      request: { flowId: 'two', draftVersion: 4n, selection: [{ nodeId: 'step', source: 1, target: 3 }] },
      review: 'digest',
    })
    expect(document.body.textContent).toContain('Saved draft v5')
    expect(document.body.textContent).not.toContain('Apply to selected drafts')
    expect(view.emitted('refresh')).toHaveLength(1)
  } finally { view.unmount() }
})

it('limits selection to 100 nodes and clears it on a page change', async () => {
  const nodes = Array.from({ length: 100 }, (_, i) => ({ ...node, id: `step${i}` }))
  const flow = { id: 'one', name: 'Large', draftVersion: 1n, nodeCount: 101 }
  vi.mocked(flowClient.listNodeUpdates)
    .mockResolvedValueOnce(create(ListNodeUpdatesResponseSchema, { flows: [{ ...flow, nodes }], nextOffset: 25 }))
    .mockResolvedValueOnce(create(ListNodeUpdatesResponseSchema, { flows: [{ ...flow, nodes: [node] }] }))
    .mockResolvedValueOnce(create(ListNodeUpdatesResponseSchema, { flows: [{ ...flow, id: 'two', nodes: [node] }] }))
  const view = mount(BuiltInUpgradeAssistant, { props: { search: '' } })
  try {
    await flushPromises()
    checkboxes()[0]?.click()
    await flushPromises()
    click('Show more nodes')
    await flushPromises()
    expect(checkboxes()[101]?.disabled).toBe(true)
    checkboxes()[1]?.click()
    await flushPromises()
    expect(checkboxes()[101]?.disabled).toBe(false)
    click('Next')
    await flushPromises()
    expect(vi.mocked(flowClient.listNodeUpdates).mock.calls[2]?.[0]).toMatchObject({ offset: 25 })
    expect(document.body.textContent).toContain('Prepare migrations (0)')
  } finally { view.unmount() }
})
