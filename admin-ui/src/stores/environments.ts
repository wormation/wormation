import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'

import { errorMessage, versionClient } from '@/api/client'
import type { EnvironmentInfo } from '@/gen/wormation/v1/version_pb'
import { useAuthStore } from '@/stores/auth'

type Catalog =
  | { status: 'idle' | 'loading' }
  | { status: 'ready'; names: string[]; environments: EnvironmentInfo[] }
  | { status: 'error'; message: string }

export const useEnvironmentStore = defineStore('environments', () => {
  const auth = useAuthStore()
  const tenantId = computed(() => auth.switchingTenant ? undefined : auth.user?.tenantId)
  const catalog = ref<Catalog>({ status: 'idle' })
  let inflight: { controller: AbortController; done: Promise<void> } | undefined

  watch(tenantId, () => {
    inflight?.controller.abort()
    inflight = undefined
    catalog.value = { status: 'idle' }
  }, { flush: 'sync' })

  async function fetchNames(signal: AbortSignal) {
    try {
      const { names, environments } = await versionClient.listEnvironments({}, { signal })
      if (!signal.aborted) catalog.value = { status: 'ready', names, environments }
    } catch (failure) {
      if (!signal.aborted) catalog.value = { status: 'error', message: errorMessage(failure) }
    } finally {
      if (!signal.aborted) inflight = undefined
    }
  }

  async function load(refresh = false) {
    if (!tenantId.value) return
    if (refresh) {
      inflight?.controller.abort()
    } else {
      if (inflight) return inflight.done
      if (catalog.value.status === 'ready') return
    }
    catalog.value = { status: 'loading' }
    const controller = new AbortController()
    inflight = { controller, done: fetchNames(controller.signal) }
    return inflight.done
  }

  return { catalog, load, tenantId }
})
