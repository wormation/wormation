import { computed, onScopeDispose, ref, watch } from 'vue'
import { flowClient } from '@/api/client'

interface UpgradeContext {
  id: string
  draftVersion: bigint
  nodes: readonly { id: string, data?: { type: string } }[]
}

export function usePluginUpgradeCount(context: () => UpgradeContext | undefined) {
  const count = ref(0)
  const refresh = ref(0)
  const onFocus = () => { refresh.value++ }
  window.addEventListener('focus', onFocus)
  onScopeDispose(() => window.removeEventListener('focus', onFocus))

  // Discovery only needs pins. Keep configuration, pinned data and edges local.
  const request = computed(() => {
    const flow = context()
    if (!flow) return undefined
    const nodes = flow.nodes.flatMap(({ id, data }) =>
      data?.type.startsWith('tenantpkg.') ? [{ id, type: data.type }] : [])
    return nodes.length ? { id: flow.id, draftVersion: flow.draftVersion, nodes } : undefined
  })

  // Canvas movements and config edits can replace nodes without changing pins.
  watch([() => request.value?.id, () => JSON.stringify(request.value?.nodes), refresh],
    async (_, __, cleanup) => {
      count.value = 0
      const flow = request.value
      if (!flow) return
      const controller = new AbortController()
      cleanup(() => controller.abort())
      try {
        const { candidates } = await flowClient.reviewPluginUpgrade({ flow }, { signal: controller.signal })
        if (!controller.signal.aborted) {
          count.value = new Set(candidates.filter(c => c.enabled && c.recommended).map(c => c.nodeId)).size
        }
      } catch {
        // A failed background check should not interrupt editing. Retry on focus.
      }
    }, { immediate: true })
  return count
}
