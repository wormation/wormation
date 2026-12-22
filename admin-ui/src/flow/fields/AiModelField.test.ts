import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { expect, test, vi } from 'vitest'

import { credentialClient } from '@/api/client'
import SearchableSelect from './SearchableSelect.vue'
import { ModelListPurpose, WatchCredentialJobResponseSchema } from '@/gen/wormation/v1/credential_pb'

import AiModelField from './AiModelField.vue'

vi.mock('@/api/client', () => ({
  credentialClient: { beginModelList: vi.fn(), watchCredentialJob: vi.fn() },
  errorMessage: (error: Error) => error.message,
}))

test('model discovery follows the editor purpose and keeps manual entry available', async () => {
  const begin = vi.mocked(credentialClient.beginModelList)
  begin.mockResolvedValueOnce({ $typeName: 'wormation.v1.BeginModelListResponse', jobId: 'chat' })
  begin.mockResolvedValueOnce({ $typeName: 'wormation.v1.BeginModelListResponse', jobId: 'embed' })
  begin.mockResolvedValueOnce({ $typeName: 'wormation.v1.BeginModelListResponse', jobId: 'decision' })
  vi.mocked(credentialClient.watchCredentialJob).mockImplementation(async function* ({ jobId }) {
    const job = jobId === 'chat'
      ? { status: 'succeeded', models: ['aws/chat', 'dynamic/support', 'aws/chat', 'azure:eu/chat'] }
      : jobId === 'decision'
        ? { status: 'succeeded', models: ['gpt-6-luna'] }
        : { status: 'failed', error: 'Catalogue unavailable' }
    yield create(WatchCredentialJobResponseSchema, { job })
  })

  const field = mount(AiModelField, {
    props: { inputId: 'model', credential: 'gateway-id', purpose: ModelListPurpose.CHAT },
    global: { stubs: { SearchableSelect: true } },
  })
  await field.get('button').trigger('click')
  await flushPromises()
  expect(begin.mock.calls[0]?.[0]).toEqual({ id: 'gateway-id', purpose: ModelListPurpose.CHAT })
  expect(field.getComponent(SearchableSelect).props('options')).toEqual([
    { value: 'dynamic/support', label: 'dynamic/support' },
    { value: 'aws/chat', label: 'aws/chat' },
    { value: 'azure:eu/chat', label: 'azure:eu/chat' },
  ])

  await field.setProps({ purpose: ModelListPurpose.EMBEDDING })
  expect(begin.mock.calls[0]?.[1]?.signal?.aborted).toBe(true)
  expect(field.findComponent(SearchableSelect).exists()).toBe(false)
  await field.get('button').trigger('click')
  await flushPromises()
  expect(begin.mock.calls[1]?.[0]).toEqual({ id: 'gateway-id', purpose: ModelListPurpose.EMBEDDING })
  expect(field.text()).toContain('Catalogue unavailable')
  await field.get('input').setValue('vendor/embed-v1')
  expect(field.emitted('update:modelValue')).toEqual([['vendor/embed-v1']])
  await field.setProps({ purpose: ModelListPurpose.DECISION })
  await field.get('button').trigger('click')
  await flushPromises()
  expect(begin.mock.calls[2]?.[0]).toEqual({ id: 'gateway-id', purpose: ModelListPurpose.DECISION })
  expect(field.text()).toContain('unfiltered list')
  expect(field.getComponent(SearchableSelect).props('options')).toEqual([
    { value: 'gpt-6-luna', label: 'gpt-6-luna' },
  ])
  field.unmount()
})

test('a failed refresh removes prior results and preserves the entered ID', async () => {
  vi.mocked(credentialClient.beginModelList)
    .mockResolvedValueOnce({ $typeName: 'wormation.v1.BeginModelListResponse', jobId: 'original' })
    .mockRejectedValueOnce(new Error('Access denied'))
  vi.mocked(credentialClient.watchCredentialJob).mockImplementation(async function* () {
    yield create(WatchCredentialJobResponseSchema, { job: { status: 'succeeded', models: ['vendor/chat'] } })
  })
  const field = mount(AiModelField, {
    props: { inputId: 'model', credential: 'gateway-id', purpose: ModelListPurpose.CHAT, modelValue: 'manual' },
  })
  await field.get('button').trigger('click')
  await flushPromises()
  expect(field.findComponent(SearchableSelect).exists()).toBe(true)
  await field.get('button').trigger('click')
  await flushPromises()
  expect(field.text()).toContain('Access denied')
  expect(field.findComponent(SearchableSelect).exists()).toBe(false)
  expect(field.get('input').element.value).toBe('manual')
  field.unmount()
})
