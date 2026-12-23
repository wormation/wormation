import { afterEach, beforeEach, expect, it, vi } from 'vitest'

import { credentialClient } from '@/api/client'
import { formatMessage, isBlankObject, reflectDefinition } from './grpc'

vi.mock('@/api/client', () => ({
  credentialClient: { beginGrpcReflection: vi.fn(), getGrpcReflection: vi.fn(), inspectGrpcDefinition: vi.fn() },
}))

beforeEach(() => { vi.useFakeTimers() })
afterEach(() => { vi.useRealTimers(); vi.resetAllMocks() })

it('recognizes a message that was not filled in', () => {
  for (const blank of [undefined, null, '', ' ', '{}', '{ \n }', {}]) expect(isBlankObject(blank)).toBe(true)
  for (const filled of ['{"id":1}', '{{ $json }}', { id: 1 }, []]) expect(isBlankObject(filled)).toBe(false)
  expect(formatMessage('{"id":"0"}')).toBe('{\n  "id": "0"\n}')
})

it('polls until the worker answers and reports its error', async () => {
  const definition = { descriptor: 'AA==', methods: [], messageJson: '' }
  vi.mocked(credentialClient.beginGrpcReflection).mockResolvedValue({ jobId: 'job' } as never)
  vi.mocked(credentialClient.getGrpcReflection)
    .mockResolvedValueOnce({ error: '' } as never)
    .mockResolvedValueOnce({ error: '', definition } as never)
    .mockResolvedValueOnce({ error: 'the server does not offer reflection' } as never)
  const signal = new AbortController().signal
  const loaded = reflectDefinition('https://api.example.com', undefined, signal)
  await vi.advanceTimersByTimeAsync(1000)
  expect(await loaded).toBe(definition)
  const failed = expect(reflectDefinition('https://api.example.com', undefined, signal)).rejects.toThrow('does not offer reflection')
  await vi.advanceTimersByTimeAsync(500)
  await failed
})

it('stops polling after the field was left', async () => {
  vi.mocked(credentialClient.beginGrpcReflection).mockResolvedValue({ jobId: 'job' } as never)
  const abort = new AbortController()
  const loaded = expect(reflectDefinition('https://api.example.com', undefined, abort.signal)).rejects.toThrow()
  abort.abort()
  await vi.advanceTimersByTimeAsync(500)
  await loaded
  expect(credentialClient.getGrpcReflection).not.toHaveBeenCalled()
})
