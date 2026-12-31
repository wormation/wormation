import { computed, ref, shallowRef, watch, type Ref } from 'vue'
import { errorMessage, flowClient } from '@/api/client'
import type { DataFlowGraph } from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'
import { mergeGraphs } from './dataFlowMap'

// Keep one overview for this visit. A drill-down has its own cursor; Back
// restores the overview without starting another tenant-wide scan.
export function useDataFlowPages(flowId: Ref<string>) {
  const auth = useAuthStore()
  const rows = shallowRef<DataFlowGraph[]>([])
  const loading = ref(false)
  const routesAvailable = ref(true)
  const failure = ref('')
  const cursor = ref('')
  const revision = ref(0)
  let overview: { rows: DataFlowGraph[], cursor: string, paused: boolean, routesAvailable: boolean } | undefined
  let pending: AbortController | undefined

  function pause() {
    pending?.abort()
    loading.value = false
  }

  async function load() {
    if (loading.value) return
    const controller = new AbortController()
    pending = controller
    const input = { flowId: flowId.value, includeConnections: auth.editor, includeRoutes: true, limit: 12 }
    loading.value = true
    failure.value = ''
    // Commit the first page immediately, then batch updates so fast responses
    // don't trigger a full graph layout and viewport reset for every page.
    let next = cursor.value
    let batch: DataFlowGraph[] = []
    let lastCommit = -Infinity
    function commit() {
      rows.value = mergeGraphs(rows.value, batch)
      cursor.value = next
      batch = []
      lastCommit = performance.now()
    }
    try {
      do {
        const page = await flowClient.getDataFlowMap({ ...input, cursor: next }, { signal: controller.signal })
        if (controller.signal.aborted) return
        if (!page.routesIncluded) routesAvailable.value = false
        if (next && next === page.nextCursor) throw new Error('Map loading stalled. Refresh the map.')
        next = page.nextCursor
        batch.push(...page.flows)
        if (!next || performance.now() - lastCommit >= 500) commit()
      } while (next)
    } catch (error) {
      if (!controller.signal.aborted) failure.value = errorMessage(error)
    } finally {
      if (!controller.signal.aborted) loading.value = false
    }
  }

  const scope = computed(() => [auth.user?.id, auth.user?.tenantId, auth.user?.role, revision.value])
  watch([scope, flowId], ([current, id], [previous, oldId], onCleanup) => {
    if (current !== previous) overview = undefined
    else if (!oldId && !failure.value && (cursor.value || !loading.value)) {
      overview = { rows: rows.value, cursor: cursor.value, paused: !loading.value && !!cursor.value, routesAvailable: routesAvailable.value }
    }
    const saved = id ? undefined : overview
    rows.value = saved?.rows ?? []
    routesAvailable.value = saved?.routesAvailable ?? true
    cursor.value = saved?.cursor ?? ''
    failure.value = ''
    loading.value = false
    if (!saved || (saved.cursor && !saved.paused)) void load()
    onCleanup(() => pending?.abort())
  }, { immediate: true })
  return { rows, cursor, routesAvailable, loading, failure, pause, load, refresh: () => { revision.value++ } }
}
