import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { ref } from 'vue'
import { afterEach, expect, it, vi } from 'vitest'

import { flowClient, packageClient } from '@/api/client'
import { GetPackageDraftResponseSchema } from '@/gen/wormation/v1/flow_package_pb'
import { GetFlowResponseSchema, ListFlowsResponseSchema } from '@/gen/wormation/v1/flow_pb'
import { flowPackage } from '../packageContext'
import SubflowField from './SubflowField.vue'

vi.mock('vue-router', () => ({ useRoute: () => ({ name: 'flow', params: { id: 'parent' }, query: {} }) }))
vi.mock('@/api/client', () => ({
  flowClient: { listFlows: vi.fn(), getFlow: vi.fn() },
  packageClient: { getPackageDraft: vi.fn() },
  errorMessage: String,
}))
enableAutoUnmount(afterEach)

const child = { id: 'child', name: 'Send receipt', hasSubflowTrigger: true }

function openField(packageName = '') {
  return mount(SubflowField, {
    props: { inputId: 'call-flowId', nodeId: 'call', flowId: child.id, hideMapping: true },
    global: { provide: { [flowPackage]: ref(packageName) }, stubs: { RouterLink: true } },
  })
}

it.each(['', 'orders'])('shows the saved name after loading choices (package: "%s")', async (packageName) => {
  vi.mocked(flowClient.getFlow).mockResolvedValueOnce(create(GetFlowResponseSchema, {
    flow: { ...child, nodes: [{ type: 'trigger.subflow' }] },
  }))
  const pending = flushPromises()
  if (packageName) {
    vi.mocked(packageClient.getPackageDraft).mockReturnValueOnce(
      pending.then(() => create(GetPackageDraftResponseSchema, { draft: { members: [child] } })),
    )
  } else {
    vi.mocked(flowClient.listFlows).mockReturnValueOnce(
      pending.then(() => create(ListFlowsResponseSchema, { flows: [child] })),
    )
  }
  const field = openField(packageName)
  expect(field.get('[role="combobox"]').text()).toBe('Loading sub-flows…')
  await flushPromises()
  expect(field.get('[role="combobox"]').text()).toBe(child.name)
  expect(field.emitted('update:flowId')).toBeUndefined()
})

it('distinguishes a failed lookup from a missing sub-flow', async () => {
  vi.mocked(flowClient.getFlow).mockResolvedValueOnce(create(GetFlowResponseSchema, {
    flow: { ...child, nodes: [{ type: 'trigger.subflow' }] },
  }))
  vi.mocked(flowClient.listFlows).mockRejectedValueOnce(new Error('Network error'))
  const field = openField()
  await flushPromises()
  expect(field.get('[role="combobox"]').text()).toBe('Could not load sub-flows')
  expect(field.text()).toContain('Network error')
})

it('marks a saved target missing from the loaded choices as unavailable', async () => {
  vi.mocked(flowClient.getFlow).mockRejectedValueOnce(new Error('Flow not found'))
  vi.mocked(flowClient.listFlows).mockResolvedValueOnce(create(ListFlowsResponseSchema))
  const field = openField()
  await flushPromises()
  expect(field.get('[role="combobox"]').text()).toBe('Unavailable sub-flow')
  expect(field.emitted('update:flowId')).toBeUndefined()
})
