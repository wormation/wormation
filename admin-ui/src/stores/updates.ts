import { defineStore } from 'pinia'
import { computed, ref, shallowRef, watch } from 'vue'

import { systemClient } from '@/api/client'
import { UpdateCheckState, type GetUpdateStatusResponse } from '@/gen/wormation/v1/system_pb'
import { useAuthStore } from './auth'

export const useUpdatesStore = defineStore('updates', () => {
  const auth = useAuthStore()
  const status = shallowRef<GetUpdateStatusResponse>()
  const busy = ref(false)
  const failed = ref(false)
  const session = computed(() => auth.installationAdmin && !auth.needsTenantSelection && !auth.tenantContextStale ? auth.user : undefined)
  const indicator = computed(() => {
    const s = status.value
    if (!session.value || !s || !(s.releasesBehind || s.installedVersionYanked)) return
    const count = s.releasesBehind
    const urgent = s.hasSecurityUpdates || s.installedVersionYanked
    const warning = s.installedVersionYanked ? 'Release yanked' : s.hasSecurityUpdates ? 'Security update' : ''
    const distance = `${count} release${count === 1 ? '' : 's'} behind`
    const label = [warning, count ? distance : '', s.latestVersion ? `latest v${s.latestVersion}` : ''].filter(Boolean).join(' — ')
    return { count, urgent, warning, label }
  })

  let manualCheck: (() => Promise<void>) | undefined
  watch(session, (user, _, cleanup) => {
    if (!user) return
    const controller = new AbortController()
    const { signal } = controller
    let lastRead = -Infinity
    let due = true
    let retry = 0
    let retryTimer: number | undefined

    async function load(manual: boolean) {
      if (signal.aborted || busy.value || (manual && status.value?.state === UpdateCheckState.DISABLED)) return
      due = false
      lastRead = Date.now()
      busy.value = true
      const options = { signal, timeoutMs: manual ? 65000 : 15000 }
      try {
        const result = manual
          ? await systemClient.checkForUpdates({}, options)
          : await systemClient.getUpdateStatus({}, options)
        if (signal.aborted) return
        status.value = result
        failed.value = false
        window.clearTimeout(retryTimer)
        if (result.state === UpdateCheckState.PENDING) {
          const delay = [10000, 30000, 60000][retry]
          if (delay !== undefined) {
            retry++
            retryTimer = window.setTimeout(schedule, delay)
          }
        } else retry = 0
      } catch {
        if (!signal.aborted) failed.value = true
      } finally {
        if (!signal.aborted) {
          busy.value = false
          if (due && !document.hidden) void load(false)
        }
      }
    }
    function schedule() {
      due = true
      if (!document.hidden) void load(false)
    }
    function resume() {
      if (!document.hidden && (due || Date.now() - lastRead >= 30000)) schedule()
    }
    manualCheck = () => load(true)
    const timer = window.setInterval(schedule, 300000)
    document.addEventListener('visibilitychange', resume)
    window.addEventListener('focus', resume)
    resume()
    cleanup(() => {
      controller.abort()
      manualCheck = undefined
      window.clearInterval(timer)
      window.clearTimeout(retryTimer)
      document.removeEventListener('visibilitychange', resume)
      window.removeEventListener('focus', resume)
      status.value = undefined
      busy.value = failed.value = false
    })
  }, { immediate: true, flush: 'sync' })
  return { status, indicator, busy, failed, checkNow: () => manualCheck?.() }
})
