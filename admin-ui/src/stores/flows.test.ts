import { create } from '@bufbuild/protobuf'
import { createPinia, setActivePinia } from 'pinia'
import { expect, test, vi } from 'vitest'
import { flowClient } from '@/api/client'
import { ListNodeTypesResponseSchema } from '@/gen/wormation/v1/flow_pb'
import { useFlowStore } from './flows'

vi.mock('@/api/client', () => ({ flowClient: { listNodeTypes: vi.fn() } }))

test('retired integrations are available only for draft replacement', async () => {
  setActivePinia(createPinia())
  const store = useFlowStore()
  const type = 'integration.manual'
  const guided = 'integration.guided'
  vi.mocked(flowClient.listNodeTypes).mockResolvedValueOnce(create(ListNodeTypesResponseSchema, {
    retiredIntegrations: [type, guided],
    guidedReplacements: [guided],
  }))
  await store.loadNodeTypes()
  expect(store.retiredIntegrations).toContain(type)
  expect(store.guidedReplacements).not.toContain(type)
  expect(store.guidedReplacements).toContain(guided)
  expect(store.typeMap.has(type)).toBe(false)
  expect(store.resolve({ type, behaviorVersion: 2 })).toBeUndefined()
})

test('refresh changes Internal Table insertion defaults while keeping saved versions pinned', async () => {
  setActivePinia(createPinia())
  const store = useFlowStore()
  const type = 'core.internal_table'
  const catalog = vi.mocked(flowClient.listNodeTypes)
  catalog.mockResolvedValueOnce(create(ListNodeTypesResponseSchema, { types: [{ type }] }))
  await store.loadNodeTypes()
  expect(store.resolve({ type })?.type).toBe(type)
  expect(store.resolve({ type, behaviorVersion: 2 })).toBeUndefined()
  for (const active of [1, 2, 1]) {
    catalog.mockResolvedValueOnce(create(ListNodeTypesResponseSchema, {
      types: [1, 2].map(behaviorVersion => ({ type, behaviorVersion, insertionDefault: behaviorVersion === active })),
    }))
    await store.loadNodeTypes(true)
    expect(store.typeMap.get(type)?.behaviorVersion).toBe(active)
    expect(store.resolve({ type })?.behaviorVersion).toBe(1)
    for (const behaviorVersion of [1, 2]) {
      expect(store.resolve({ type, behaviorVersion })?.behaviorVersion).toBe(behaviorVersion)
    }
  }
})
