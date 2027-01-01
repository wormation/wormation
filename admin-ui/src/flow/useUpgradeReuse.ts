import { computed, ref, shallowRef, watch } from 'vue'
import { pluginClient } from '@/api/client'
import type { PluginUpgradeCandidate } from '@/gen/wormation/v1/flow_pb'
import type { PluginCredentialCandidate } from '@/gen/wormation/v1/plugin_pb'

type Links = { installation: string, signer: string, accounts: Map<string, PluginCredentialCandidate> }
const none = (): Links => ({ installation: '', signer: '', accounts: new Map() })

/** Load the same account review as Manage capabilities for the connections in this draft. */
export function useUpgradeReuse(
  release: () => PluginUpgradeCandidate | undefined,
  originalIds: () => Set<string>,
) {
  const links = shallowRef(none())
  const revision = ref(0)
  watch([release, revision], async ([target], _, cleanup) => {
    links.value = none()
    if (!target) return
    const remaining = originalIds()
    const controller = new AbortController()
    cleanup(() => controller.abort())
    let after = ''
    const found = none()
    try {
      while (remaining.size) {
        const page = await pluginClient.listPluginCredentials({
          package: target.package, version: target.targetVersion, after,
        }, { signal: controller.signal })
        if (controller.signal.aborted || (found.installation && page.installation !== found.installation)) return
        found.installation = page.installation
        found.signer = page.signer
        for (const candidate of page.candidates) {
          if (remaining.delete(candidate.id) && !candidate.linked) found.accounts.set(candidate.id, candidate)
        }
        if (!page.next || page.next === after) break
        after = page.next
      }
      links.value = found
    } catch {
      // The picker and server review still work without administrator diagnostics.
    }
  })
  const reasons = computed(() => new Map([...links.value.accounts.values()]
    .filter(c => c.reason).map(c => [c.id, c.reason])))
  return { links, reasons, refresh: () => { revision.value++ } }
}
