// @vitest-environment jsdom
import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { beforeEach, expect, it, vi } from 'vitest'

import { confirmState, settleConfirm } from '@/composables/useConfirm'
import { ListWorkersResponseSchema, type WorkerRegistration } from '@/gen/wormation/v1/system_pb'
import WorkersView from './WorkersView.vue'
import { useFlowStore } from '@/stores/flows'

const client = vi.hoisted(() => ({
  listNodeTypes: vi.fn(),
  listWorkers: vi.fn(),
  setWorkerPause: vi.fn(),
  setInstallationPause: vi.fn(),
  activatePluginProtocol: vi.fn(),
}))
vi.mock('@/api/client', () => ({ systemClient: client, flowClient: client, errorMessage: String }))

beforeEach(() => {
  vi.resetAllMocks()
  setActivePinia(createPinia())
})

async function show(global = false) {
  client.listWorkers.mockResolvedValue(create(ListWorkersResponseSchema, {
    pauseControls: true, globallyPaused: global, individualPauses: global ? 1 : 0,
    workers: [{
      instanceId: 'process', workerId: 'shared', online: true, pauseSupported: true,
      individuallyPaused: global, outstandingClaims: 1, lastSeenAt: new Date().toISOString(),
    }],
  }))
  const view = mount(WorkersView)
  await flushPromises()
  function button(label: string) {
    const match = view.findAll('button').find(b => b.text() === label)
    if (!match) throw new Error(`Missing ${label}`)
    return match
  }
  return { view, button }
}

it('distinguishes worker support from activation and confirms the server target', async () => {
  const protocol = { supportedPluginProtocol: '0.4.0', activePluginProtocol: '0.3.0', pauseControls: true }
  client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema, {
    ...protocol, globallyPaused: true,
    workers: [{ online: true, pluginProtocols: ['0.2.0', '0.3.0'] }, { instanceId: 'old' }],
  }))
  const { view, button } = await show()
  expect(view.text()).toContain('Plugin protocols: 0.2.0, 0.3.0')
  expect(view.text()).toContain('Plugin protocols: Not reported')
  expect(button('Update protocol').element.disabled).toBe(true)
  for (const globallyPaused of [false, true]) {
    client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema, { ...protocol, globallyPaused }))
    await button('Refresh').trigger('click')
    await flushPromises()
    expect(button('Update protocol').element.disabled).toBe(!globallyPaused)
  }
  await button('Update protocol').trigger('click')
  expect(confirmState.title).toContain('0.4.0')
  settleConfirm(false)
  await flushPromises()
  expect(client.activatePluginProtocol).not.toHaveBeenCalled()
  client.activatePluginProtocol.mockRejectedValueOnce(new Error('Drain jobs first'))
  client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema, { ...protocol, globallyPaused: true }))
  await button('Update protocol').trigger('click')
  settleConfirm(true)
  await flushPromises()
  expect(view.text()).toContain('Could not update plugin protocol.')
  expect(view.text()).toContain('Drain jobs first')
  expect(client.listNodeTypes).not.toHaveBeenCalled()
  const flows = useFlowStore()
  client.listNodeTypes.mockResolvedValueOnce({ types: [{ type: 'integration.mysql' }] })
  await flows.loadNodeTypes()
  client.listNodeTypes.mockRejectedValueOnce(new Error('Offline'))
  expect(button('Update protocol').element.disabled).toBe(false)
  client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema, {
    ...protocol, globallyPaused: true, activePluginProtocol: '0.4.0',
  }))
  await button('Update protocol').trigger('click')
  settleConfirm(true)
  await flushPromises()
  expect(client.activatePluginProtocol).toHaveBeenCalledWith({ target: '0.4.0' }, expect.anything())
  expect(view.text()).toContain('Active: 0.4.0')
  expect(view.text()).not.toContain('Drain jobs first')
  expect(view.text()).not.toContain('Update protocol')
  expect(view.text()).toContain('Protocol activated. Could not refresh node types.')
  expect(flows.typeMap.get('integration.mysql')?.behaviorVersion).toBeUndefined()
  client.listNodeTypes.mockResolvedValueOnce({ types: [{ type: 'integration.mysql', insertionDefault: true, behaviorVersion: 2 }] })
  await button('Retry loading node types').trigger('click')
  await flushPromises()
  expect(client.listNodeTypes).toHaveBeenLastCalledWith({ includeBehaviorVersions: true })
  expect(flows.typeMap.get('integration.mysql')?.behaviorVersion).toBe(2)
  expect(view.text()).not.toContain('Retry loading node types')
  expect(client.activatePluginProtocol).toHaveBeenCalledTimes(2)
  view.unmount()
})

it('allows a compatible online worker only after a fresh drained pause report', async () => {
  const { view, button } = await show()
  for (const [worker, reason] of [
    [{ pluginProtocols: [] }, 'Every online worker'],
    [{ outstandingClaims: 1 }, 'finish claimed jobs'],
    [{ reportStale: true }, 'report their pause status'],
    [{}, 'Worker checks passed'],
  ] satisfies [Partial<WorkerRegistration>, string][]) {
    client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema, {
      supportedPluginProtocol: '0.3.0', activePluginProtocol: '0.2.0',
      pauseControls: true, globallyPaused: true,
      workers: [{ online: true, pauseSupported: true, pluginProtocols: ['0.3.0'], ...worker }],
    }))
    await button('Refresh').trigger('click')
    await flushPromises()
    expect(view.text()).toContain(reason)
    expect(button('Update protocol').element.disabled).toBe(reason !== 'Worker checks passed')
  }
  view.unmount()
})

it('confirms the count and preserves individual pauses on request', async () => {
  const { view, button } = await show(true)
  expect(view.text()).toContain('Draining (1)')
  expect(button('Resume').element.disabled).toBe(true)
  await button('Resume all').trigger('click')
  expect(confirmState.message).toContain('Clear 1 individual pause')
  settleConfirm(false)
  await flushPromises()
  expect(client.setInstallationPause).not.toHaveBeenCalled()
  await button('End global pause only').trigger('click')
  settleConfirm(true)
  await flushPromises()
  expect(client.setInstallationPause).toHaveBeenCalledWith({ paused: false, clearIndividual: false }, expect.anything())
  view.unmount()
})

it('reloads a stale instance and keeps both operation and refresh errors visible', async () => {
  const { view, button } = await show()
  client.setWorkerPause.mockRejectedValueOnce(new Error('offline'))
  client.listWorkers.mockRejectedValueOnce(new Error('unavailable'))
  await button('Pause').trigger('click')
  await flushPromises()
  expect(client.setWorkerPause).toHaveBeenCalledWith({ instanceId: 'process', paused: true }, expect.anything())
  expect(client.listWorkers).toHaveBeenCalledTimes(2)
  expect(view.text()).toContain('offline')
  expect(view.text()).toContain('unavailable')
  expect(button('Pause').element.disabled).toBe(true)
  view.unmount()
})

it('confirms backlog risk with no workers and hides controls on an older server', async () => {
  client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema, { pauseControls: true }))
  const { view, button } = await show()
  await button('Pause all').trigger('click')
  expect(confirmState.message).toContain('time out')
  client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema))
  settleConfirm(true)
  await flushPromises()
  expect(client.setInstallationPause).toHaveBeenCalledWith({ paused: true, clearIndividual: false }, expect.anything())
  expect(view.text()).not.toContain('Pause all')
  view.unmount()
})

it('refreshes draining reports and blocks new pauses during an upgrade', async () => {
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
  try {
    const { view, button } = await show(true)
    client.listWorkers.mockResolvedValueOnce(create(ListWorkersResponseSchema, {
      pauseControls: true,
      workers: [
        { instanceId: 'old', online: true },
        { instanceId: 'new', online: true, pauseSupported: true },
      ],
    }))
    await vi.advanceTimersByTimeAsync(5000)
    await flushPromises()
    expect(view.text()).toContain('Upgrade all workers')
    expect(button('Pause all').element.disabled).toBe(true)
    expect(button('Pause').element.disabled).toBe(true)
    view.unmount()
    await vi.advanceTimersByTimeAsync(5000)
    expect(client.listWorkers).toHaveBeenCalledTimes(2)
  } finally {
    vi.useRealTimers()
  }
})
