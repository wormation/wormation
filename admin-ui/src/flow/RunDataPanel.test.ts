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
const capture = vi.fn(async () => undefined)
const unpin = vi.fn()
let pinned = false
const global = {
  provide: {
    [expressionNodes]: computed(() => []),
    [pinActions]: { ports: () => ['yes', 'no'], pinned: () => pinned, edit: vi.fn(), show: vi.fn(), unpin, capture },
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

test('one toggle pins every port of the displayed run and unpins again', async () => {
  vi.mocked(runClient.getNodeData).mockResolvedValue(recorded)
  const button = (text: string) => panel.findAll('button').find(b => b.text().includes(text))
  const panel = mount(RunDataPanel, {
    props: { version: '1', runId: 'old', nodeId: 'branch', side: 'output', canPin: true }, global,
  })
  await flushPromises()
  await button('Pin output')?.trigger('click')
  expect(capture).toHaveBeenCalledWith('branch', 'old', undefined)
  await panel.setProps({ runId: 'new', side: 'input', nodeId: 'target' })
  await flushPromises()
  await button('Pin source output')?.trigger('click')
  expect(capture).toHaveBeenLastCalledWith('branch', 'new', 'yes')
  await panel.setProps({ canPin: false })
  expect(button('Pin source output')).toBeUndefined()
  pinned = true
  await panel.setProps({ canPin: true, side: 'output', nodeId: 'branch', runId: undefined, localSources: [{ ...source, items: [{ pinned: 1 }] }] })
  await flushPromises()
  expect(button('Pinned')?.attributes('aria-pressed')).toBe('true')
  expect(button('Replace pin')).toBeUndefined()
  await button('Pinned')?.trigger('click')
  expect(unpin).toHaveBeenCalledWith('branch')
  pinned = false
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
