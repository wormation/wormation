import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, test, vi } from 'vitest'
import { computed } from 'vue'
import { runClient } from '@/api/client'
import { GetNodeDataResponseSchema } from '@/gen/wormation/v1/run_pb'
import { expressionNodes } from './dataMapping'
import { pinActions } from './pins'
import RunDataPanel from './RunDataPanel.vue'

vi.mock('@/api/client', () => ({ runClient: { getNodeData: vi.fn() }, errorMessage: String }))
enableAutoUnmount(afterEach)
const capture = vi.fn(async (_id: string, _run: string, _port: string | undefined, current: () => boolean) => {
  expect(current()).toBe(true)
})
const global = {
  provide: {
    [expressionNodes]: computed(() => []),
    [pinActions]: { ports: () => ['yes', 'no'], capture },
  },
}
const source = { nodeId: 'branch', port: 'yes', toPort: 'main', itemCount: 100n }
const recorded = create(GetNodeDataResponseSchema, {
  sources: [source], selected: source, itemsJson: '[{"name":"recorded"}]', total: 100n, status: 'succeeded',
})

test('switching trigger recordings clears the old event even if the new run is unavailable', async () => {
  vi.mocked(runClient.getNodeData).mockResolvedValueOnce(recorded).mockRejectedValueOnce(new Error('Run deleted'))
  const panel = mount(RunDataPanel, {
    props: { version: 'recorded', runId: 'old', nodeId: 'start', side: 'input', isTrigger: true }, global,
  })
  await flushPromises()
  expect(panel.text()).toContain('Trigger input (100 items)')
  expect(panel.text()).toContain('recorded')
  await panel.setProps({ runId: 'new' })
  await flushPromises()
  expect(panel.text()).toContain('Run deleted')
  expect(panel.text()).not.toContain('recorded')
  expect(panel.text()).not.toContain('100 items')
})

test('multi-port capture uses the recorded source and expires when the run switches', async () => {
  vi.mocked(runClient.getNodeData).mockResolvedValue(recorded)
  const panel = mount(RunDataPanel, {
    props: { version: '1', runId: 'old', nodeId: 'branch', side: 'output', canPin: true }, global,
  })
  await flushPromises()
  await panel.findAll('button').find(b => b.text() === 'Pin all outputs')?.trigger('click')
  expect(capture).toHaveBeenCalledWith('branch', 'old', undefined, expect.any(Function))
  const current = capture.mock.lastCall?.[3]
  await panel.setProps({ runId: 'new', side: 'input', nodeId: 'target' })
  await flushPromises()
  expect(current?.()).toBe(false)
  await panel.findAll('button').find(b => b.text().includes('Pin source output'))?.trigger('click')
  expect(capture).toHaveBeenLastCalledWith('branch', 'new', 'yes', expect.any(Function))
  await panel.setProps({ canPin: false })
  expect(panel.text()).not.toContain('Pin source output')
})

test('a late recorded response cannot replace a local sample or its empty replacement', async () => {
  let release: (() => void) | undefined
  vi.mocked(runClient.getNodeData).mockReturnValueOnce(new Promise(resolve => {
    release = () => resolve(recorded)
  }))
  const panel = mount(RunDataPanel, {
    props: { version: '1', runId: 'old', nodeId: 'target', side: 'input', mappingOnly: true }, global,
  })
  await panel.setProps({ runId: undefined, localSources: [{ ...source, items: [{ fresh: 1 }] }] })
  expect(release).toBeDefined()
  release?.()
  await flushPromises()
  expect(panel.text()).toContain('fresh')
  expect(panel.text()).not.toContain('recorded')
  await panel.setProps({ localSources: [source] })
  expect(panel.text()).toContain('omitted')
  expect(panel.text()).not.toContain('fresh')
  await panel.setProps({ localSources: [{ ...source, items: [] }] })
  expect(panel.text()).not.toContain('omitted')
  expect(panel.text()).toContain('0 items')
})
