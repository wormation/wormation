import { Code, ConnectError } from '@connectrpc/connect'
import { defineStore } from 'pinia'
import { computed, ref, shallowRef, watch } from 'vue'
import { useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { runClient } from '@/api/client'
import type { GetMyApprovalSummaryResponse } from '@/gen/wormation/v1/run_pb'
import { pushActive, pushDevice } from '@/lib/approvalPush'
import { useAuthStore } from './auth'

type Summary = Pick<GetMyApprovalSummaryResponse, 'approvalId' | 'runId' | 'createdAt' | 'pending'>

export function newAssignments(previous: Summary, latest: Summary) {
  if (!latest.approvalId || previous.approvalId === latest.approvalId) return 0
  if (latest.createdAt < previous.createdAt ||
    (latest.createdAt === previous.createdAt && latest.approvalId <= previous.approvalId)) return 0
  return Math.max(1, latest.pending - previous.pending)
}

export const useApprovalNotices = defineStore('approvalNotices', () => {
  const auth = useAuthStore()
  const router = useRouter()
  const summary = shallowRef<Summary>()
  const unavailable = ref(false)
  const arrival = ref('')
  const badge = computed(() => unavailable.value ? '?' : (summary.value?.pending ?? 0) >= 100
    ? '99+' : String(summary.value?.pending || ''))
  const label = computed(() => unavailable.value ? 'Approval count unavailable'
    : badge.value === '1' ? '1 pending approval' : `${badge.value || '0'} pending approvals`)
  let refresh = () => {}

  watch(() => auth.operator && !auth.needsTenantSelection && !auth.switchingTenant && !auth.tenantContextStale
    ? `${auth.user?.id}:${auth.user?.tenantId}` : '', (identity, _, cleanup) => {
    summary.value = undefined
    unavailable.value = false
    arrival.value = ''
    if (!identity) return
    const controller = new AbortController()
    const signal = controller.signal
    const headers = { 'x-wormation-notification-context': identity }
    let timer: number | undefined
    let inFlight = false
    let again = false
    let delay = 15000
    let unsupported = false
    let notice: string | number | undefined
    async function check() {
      if (signal.aborted || unsupported || document.hidden) return
      if (inFlight) return
      window.clearTimeout(timer)
      inFlight = true
      try {
        const latest = await runClient.getMyApprovalSummary({}, {
          signal, timeoutMs: 10000, headers,
        })
        if (signal.aborted) return
        const count = summary.value ? newAssignments(summary.value, latest) : 0
        if (notice !== undefined && latest.approvalId !== summary.value?.approvalId) toast.dismiss(notice)
        if (count) {
          arrival.value = latest.approvalId
          if (document.hasFocus() && router.currentRoute.value.name !== 'approvals') {
            const query = count > 1 ? {} : { run: latest.runId, request: latest.approvalId }
            notice = toast(count > 1 ? 'New approvals assigned to you' : 'New approval assigned to you', {
              action: { label: 'Review', onClick: () => { if (!signal.aborted) void router.push({ name: 'approvals', query }) } },
            })
          }
        }
        summary.value = latest
        unavailable.value = false
        delay = 15000
      } catch (error) {
        if (signal.aborted) return
        const code = ConnectError.from(error).code
        unsupported = code === Code.Unimplemented || code === Code.PermissionDenied
        summary.value = undefined
        arrival.value = ''
        if (notice !== undefined) toast.dismiss(notice)
        unavailable.value = !unsupported
        delay = Math.min(delay * 2, 120000)
      } finally {
        inFlight = false
        if (!signal.aborted && !unsupported) timer = window.setTimeout(check, again ? 0 : delay)
        again = false
      }
    }
    refresh = () => {
      if (inFlight) again = true
      else void check()
    }
    // Permission may have been revoked outside Wormation. A visit never
    // creates a subscription or requests permission.
    async function reconcile() {
      const deviceId = pushDevice()
      if (!deviceId || document.hidden || router.currentRoute.value.name === 'profile') return
      try {
        if (await pushActive() || signal.aborted || deviceId !== pushDevice()) return
        const options = { signal, timeoutMs: 10000, headers }
        const p = await runClient.getNotificationPreferences({ deviceId }, options)
        if (p.pushEnabled && !signal.aborted && deviceId === pushDevice()) {
          await runClient.updateNotificationPreferences({ deviceId, action: { case: 'disablePush', value: true } }, options)
        }
      } catch {
        // A transient browser or server failure must not change consent.
      }
    }
    window.addEventListener('focus', reconcile, { signal })
    void reconcile()
    document.addEventListener('visibilitychange', check, { signal })
    window.addEventListener('focus', check, { signal })
    window.addEventListener('online', check, { signal })
    cleanup(() => {
      controller.abort()
      window.clearTimeout(timer)
      if (notice !== undefined) toast.dismiss(notice)
      refresh = () => {}
    })
    void check()
  }, { immediate: true, flush: 'sync' })
  return { badge, label, arrival, refresh: () => refresh() }
})
