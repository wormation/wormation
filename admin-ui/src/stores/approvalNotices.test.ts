import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { flushPromises } from '@vue/test-utils'
import { createPinia, disposePinia } from 'pinia'
import { describe, expect, it, vi } from 'vitest'
import { toast } from 'vue-sonner'
import { runClient } from '@/api/client'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { GetMyApprovalSummaryResponseSchema } from '@/gen/wormation/v1/run_pb'
import { useAuthStore } from './auth'
import { newAssignments, useApprovalNotices } from './approvalNotices'

vi.mock('@/api/client', () => ({ runClient: { getMyApprovalSummary: vi.fn() } }))
vi.mock('vue-router', () => ({ useRouter: () => ({ currentRoute: { value: { name: 'flows' } } }) }))
vi.mock('vue-sonner', () => ({ toast: Object.assign(vi.fn(() => 'notice'), { dismiss: vi.fn() }) }))

it('samples visible sessions once, recovers silently and drops stale arrivals on tenant or role changes', async () => {
  vi.useFakeTimers()
  const pinia = createPinia()
  const auth = useAuthStore(pinia)
  const store = useApprovalNotices(pinia)
  const read = vi.mocked(runClient.getMyApprovalSummary)
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
  vi.spyOn(document, 'hasFocus').mockReturnValue(true)
  const sample = (approvalId: string) => create(GetMyApprovalSummaryResponseSchema, {
    pending: 100, runId: 'purchase', approvalId, createdAt: approvalId,
  })
  try {
    expect(store).toBe(useApprovalNotices(pinia))
    expect(read).not.toHaveBeenCalled()
    read.mockResolvedValueOnce(sample('a'))
    auth.user = create(UserSchema, { id: 'manager', role: 'operator', tenantId: 'shop' })
    window.dispatchEvent(new Event('focus'))
    await flushPromises()
    expect(read).toHaveBeenCalledOnce()
    expect(store.badge).toBe('99+')
    expect(toast).not.toHaveBeenCalled()
    read.mockResolvedValueOnce(sample('b'))
    await vi.advanceTimersByTimeAsync(15000)
    expect(toast).toHaveBeenCalledOnce()
    expect(store.arrival).toBe('b')
    hidden.mockReturnValue(true)
    await vi.advanceTimersByTimeAsync(60000)
    expect(read).toHaveBeenCalledTimes(2)
    hidden.mockReturnValue(false)
    read.mockRejectedValueOnce(new ConnectError('Offline', Code.Unavailable))
    document.dispatchEvent(new Event('visibilitychange'))
    await flushPromises()
    expect(store.badge).toBe('?')
    read.mockResolvedValueOnce(sample('c'))
    window.dispatchEvent(new Event('online'))
    await flushPromises()
    expect(toast).toHaveBeenCalledOnce()
    expect(store.badge).toBe('99+')
    read.mockResolvedValueOnce(sample('d'))
    store.refresh()
    auth.switchingTenant = 'other'
    await flushPromises()
    expect(store.badge).toBe('')
    expect(store.arrival).toBe('')
    expect(toast).toHaveBeenCalledOnce()
    read.mockRejectedValueOnce(new ConnectError('Older server', Code.Unimplemented))
    auth.switchingTenant = undefined
    await flushPromises()
    expect(store.badge).toBe('')
    auth.user.role = 'viewer'
    await vi.advanceTimersByTimeAsync(60000)
    expect(read).toHaveBeenCalledTimes(6)
  } finally {
    disposePinia(pinia)
    vi.restoreAllMocks()
    vi.useRealTimers()
  }
})

describe('assignment notifications', () => {
  const first = { approvalId: 'b', runId: 'purchase', pending: 1, createdAt: '2026-12-27T13:14:00.002000Z' }
  it('distinguishes another approval on the same run with no count change', () => {
    expect(newAssignments(first, { ...first, approvalId: 'c', createdAt: '2026-12-27T13:14:00.002001Z' })).toBe(1)
  })
  it('does not announce an older request after closing the newest', () => {
    expect(newAssignments(first, { ...first, approvalId: 'a' })).toBe(0)
    expect(newAssignments(first, { ...first, approvalId: 'z', createdAt: '2026-12-27T13:14:00.001000Z' })).toBe(0)
    expect(newAssignments(first, { ...first, approvalId: '', pending: 0 })).toBe(0)
  })
  it('groups simultaneous arrivals and ignores a repeated sample', () => {
    const latest = { ...first, approvalId: 'd', pending: 3 }
    expect(newAssignments(first, latest)).toBe(2)
    expect(newAssignments(latest, latest)).toBe(0)
  })
})
