import { ref, shallowRef, watch } from 'vue'
import { pluginClient } from '@/api/client'
import type { PluginUpgradeCandidate } from '@/gen/wormation/v1/flow_pb'

/** Supplement the picker with the same read-only reasons shown in Manage capabilities. */
export function useUpgradeReuseReasons(
  release: () => PluginUpgradeCandidate | undefined,
  originalIds: () => Set<string>,
) {
  const reasons = shallowRef(new Map<string, string>())
  const revision = ref(0)
  watch([release, revision], async ([target], _, cleanup) => {
    reasons.value = new Map()
    if (!target) return
    const remaining = originalIds()
    const controller = new AbortController()
    cleanup(() => controller.abort())
    let after = ''
    let installation = ''
    const found = new Map<string, string>()
    try {
      while (remaining.size) {
        const page = await pluginClient.listPluginCredentials({
          package: target.package, version: target.targetVersion, after,
        }, { signal: controller.signal })
        if (controller.signal.aborted || (installation && page.installation !== installation)) return
        installation = page.installation
        for (const candidate of page.candidates) {
          if (remaining.delete(candidate.id) && !candidate.linked && candidate.reason) {
            found.set(candidate.id, candidate.reason)
          }
        }
        if (!page.next || page.next === after) break
        after = page.next
      }
      reasons.value = found
    } catch {
      // The picker and server review still work without administrator diagnostics.
    }
  })
  return { reasons, refresh: () => { revision.value++ } }
}
