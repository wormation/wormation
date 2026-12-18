import { create } from '@bufbuild/protobuf'
import { flushPromises } from '@vue/test-utils'
import { effectScope, ref } from 'vue'
import { expect, test, vi } from 'vitest'
import { flowClient } from '@/api/client'
import { ReviewPluginUpgradeResponseSchema } from '@/gen/wormation/v1/flow_pb'
import { usePluginUpgradeCount } from './usePluginUpgradeCount'

vi.mock('@/api/client', () => ({ flowClient: { reviewPluginUpgrade: vi.fn() } }))

const review = vi.mocked(flowClient.reviewPluginUpgrade)
const plugin = { id: 'project', data: { type: 'tenantpkg.gitlab.project@1.0.0:abc' } }
const eligible = { nodeId: plugin.id, enabled: true, recommended: true }

test('counts nodes once, ignores manual choices and refreshes after uninstall', async () => {
  const scope = effectScope()
  const nodes = ref([plugin, { ...plugin, id: 'other' }])
  review.mockResolvedValueOnce(create(ReviewPluginUpgradeResponseSchema, { candidates: [
    { ...eligible, targetVersion: '1.1.0' },
    { ...eligible, targetVersion: '2.0.0' },
    { nodeId: 'other', enabled: true, recommended: false },
    { nodeId: 'other', enabled: false, recommended: false },
  ] }))
  try {
    const count = scope.run(() => usePluginUpgradeCount(() => ({ id: 'flow', draftVersion: 1n, nodes: nodes.value })))
    await flushPromises()
    expect(count?.value).toBe(1)
    nodes.value = [...nodes.value]
    await flushPromises()
    expect(review).toHaveBeenCalledTimes(1)
    review.mockResolvedValueOnce(create(ReviewPluginUpgradeResponseSchema))
    window.dispatchEvent(new Event('focus'))
    await flushPromises()
    expect(count?.value).toBe(0)
  } finally {
    scope.stop()
  }
})

test('skips built-ins and discards late results after removing the plugin', async () => {
  review.mockClear()
  const scope = effectScope()
  const nodes = ref([{ id: 'start', data: { type: 'core.start' } }])
  let finish: () => void = () => { throw new Error('Review never started') }
  review.mockImplementationOnce(() => new Promise(resolve => {
    finish = () => resolve(create(ReviewPluginUpgradeResponseSchema, { candidates: [eligible] }))
  }))
  try {
    const count = scope.run(() => usePluginUpgradeCount(() => ({ id: 'flow', draftVersion: 1n, nodes: nodes.value })))
    expect(review).not.toHaveBeenCalled()
    nodes.value.push(plugin)
    await flushPromises()
    expect(review).toHaveBeenCalledTimes(1)
    nodes.value.pop()
    await flushPromises()
    finish()
    await flushPromises()
    expect(count?.value).toBe(0)
  } finally {
    scope.stop()
  }
})
