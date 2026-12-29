<script setup lang="ts">
import { Boxes, ChevronRight, Download, Globe, KeyRound, RefreshCw, Search, ShieldCheck, SlidersHorizontal, Trash2 } from '@lucide/vue'
import { computed, ref } from 'vue'
import NodeIcon from '@/components/NodeIcon.vue'
import PluginSize from '@/components/PluginSize.vue'
import PluginStatus from '@/components/PluginStatus.vue'
import ProtectedBindings from '@/components/ProtectedBindings.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { isNewer } from '@/composables/usePluginUpdates'
import type { NodeType } from '@/gen/wormation/v1/flow_pb'
import type { CuratedPlugin, PluginOrigin, PluginVersion } from '@/gen/wormation/v1/plugin_pb'
import { isTested, sameRepository } from '@/lib/pluginQuality'
import { useAuthStore } from '@/stores/auth'
import PluginQualityBadge from './PluginQualityBadge.vue'

type Row = {
  plugin: PluginVersion
  nodes: { kind: string; id: string; descriptor?: NodeType }[]
  update: { reasons: string; warning?: string }
}
const props = defineProps<{ rows: Row[]; curated: Map<string, CuratedPlugin>; busy: boolean; reportsSize: boolean; supportsLink?: boolean }>()
const emit = defineEmits<{
  open: [plugin: PluginVersion]
  remove: [plugin: PluginVersion]
  upgrade: [plugin: PluginVersion]
  updates: [origin: PluginOrigin]
  install: [plugin: CuratedPlugin]
  link: [plugin: PluginVersion]
}>()
const auth = useAuthStore()
const query = ref('')
const shown = computed(() => {
  const words = query.value.toLocaleLowerCase().split(/\s+/).filter(Boolean)
  return props.rows.filter(({ plugin, nodes }) => {
    const text = [plugin.package, plugin.version, plugin.origin?.repository, ...nodes.map(node => node.descriptor?.displayName ?? node.id)]
      .join(' ').toLocaleLowerCase()
    return words.every(word => text.includes(word))
  })
})
function quality(plugin: PluginVersion) {
  const entry = plugin.origin && props.curated.get(String(plugin.origin.repositoryId))
  if (!entry || entry.package !== plugin.package || !sameRepository(entry, plugin)) return
  const version = entry.tag.slice(1)
  // Offer the tested release once, on the versions it would replace.
  const newer = isNewer(version, plugin.version)
    && !props.rows.some(row => row.plugin.package === entry.package && !isNewer(version, row.plugin.version))
  return { entry, tested: isTested(entry, plugin), newer }
}
</script>

<template>
  <div class="space-y-3">
    <div
      v-if="rows.length > 4"
      class="relative max-w-md"
    >
      <Search
        class="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground"
        aria-hidden="true"
      />
      <Input
        v-model="query"
        type="search"
        aria-label="Find an installed plugin"
        placeholder="Find an installed plugin or node"
        class="pl-9"
        maxlength="100"
      />
    </div>
    <p
      v-if="!shown.length"
      class="rounded-2xl border border-dashed p-8 text-center text-sm text-muted-foreground"
    >
      No installed plugin matches “{{ query }}”.
    </p>
    <ul
      v-if="shown.length"
      class="grid gap-3"
    >
      <li
        v-for="{ plugin, nodes, update } in shown"
        :id="`installation-${plugin.installation}`"
        :key="`${plugin.package}@${plugin.version}`"
        tabindex="-1"
        class="min-w-0 rounded-2xl border bg-card p-4 text-card-foreground shadow-sm transition-colors hover:border-primary/40 sm:p-5"
      >
        <div class="flex flex-wrap items-center justify-between gap-4">
          <div class="flex min-w-0 flex-1 basis-72 items-start gap-3">
            <div class="grid size-11 shrink-0 place-items-center rounded-xl bg-primary/10 text-primary-text">
              <NodeIcon
                :name="plugin.icon || 'package'"
                :glyph="plugin.customIcon"
                class="size-5"
              />
            </div>
            <div class="min-w-0 space-y-1">
              <div class="flex flex-wrap items-center gap-2">
                <h2 class="font-semibold [overflow-wrap:anywhere]">
                  {{ plugin.package }}
                </h2>
                <span class="rounded bg-muted px-1.5 py-0.5 font-mono text-xs text-muted-foreground [overflow-wrap:anywhere]">v{{ plugin.version }}</span>
                <template v-if="quality(plugin)">
                  <PluginQualityBadge
                    v-if="quality(plugin)?.tested"
                    :level="quality(plugin)!.entry.quality"
                  />
                  <span
                    v-else
                    class="rounded-full border px-2 py-0.5 text-xs text-muted-foreground"
                    :title="`The team tested ${quality(plugin)!.entry.tag}`"
                  >This version is not rated</span>
                </template>
                <span
                  v-else-if="curated.size && !plugin.credentialProvider"
                  class="rounded-full border px-2 py-0.5 text-xs text-muted-foreground"
                  title="This plugin is not part of the curated list"
                >Not rated</span>
                <span
                  v-if="update.reasons"
                  class="min-w-0 text-xs [overflow-wrap:anywhere]"
                ><strong class="rounded border px-1.5 py-0.5">Outdated</strong> · {{ update.reasons }}</span>
                <span
                  v-if="plugin.credentialProvider"
                  class="text-xs font-medium text-primary-text"
                >Credential provider</span>
                <PluginStatus
                  v-else
                  :state="plugin.enabled ? 'Enabled' : 'Disabled'"
                />
                <span
                  v-if="plugin.nodeCount !== undefined && plugin.flowCount !== undefined"
                  class="text-xs text-muted-foreground"
                  title="Current drafts and published flows. A node in both counts once."
                >
                  {{ plugin.nodeCount === 0n ? 'No linked nodes' : `${plugin.nodeCount} ${plugin.nodeCount === 1n ? 'node' : 'nodes'} in ${plugin.flowCount} ${plugin.flowCount === 1n ? 'flow' : 'flows'}` }}
                </span>
              </div>
              <p
                v-if="update.warning"
                class="text-xs text-muted-foreground [overflow-wrap:anywhere]"
              >
                {{ update.warning }} · Use Check for updates to refresh.
              </p>
              <p class="text-sm text-muted-foreground [overflow-wrap:anywhere]">
                <span v-if="plugin.origin">{{ plugin.origin.instanceName || (plugin.origin.sourceId ? 'Git' : 'GitHub') }} · </span>
                {{ plugin.origin?.repository || 'Uploaded package' }}
                <span v-if="plugin.origin?.tag"> · {{ plugin.origin.tag }}</span>
                <Button
                  v-if="supportsLink && plugin.installation && !plugin.origin"
                  size="sm"
                  variant="link"
                  :disabled="busy"
                  @click="emit('link', plugin)"
                >
                  Link to Marketplace
                </Button>
              </p>
            </div>
          </div>
          <div class="flex flex-wrap items-center gap-1.5">
            <Button
              v-if="quality(plugin)?.newer"
              size="sm"
              :disabled="busy"
              @click="emit('install', quality(plugin)!.entry)"
            >
              <Download /> Install tested {{ quality(plugin)!.entry.tag }}
            </Button>
            <Button
              v-if="update.reasons && !plugin.credentialProvider"
              size="sm"
              variant="outline"
              :disabled="busy"
              :aria-label="`Upgrade assistant for ${plugin.package} ${plugin.version}`"
              @click="emit('upgrade', plugin)"
            >
              Upgrade assistant
            </Button>
            <Button
              size="sm"
              variant="outline"
              :disabled="busy"
              @click="emit('open', plugin)"
            >
              <SlidersHorizontal /> {{ plugin.credentialProvider ? 'Manage credential types' : 'Manage capabilities' }}
            </Button>
            <Button
              v-if="plugin.origin"
              size="icon-sm"
              variant="ghost"
              title="Check for updates"
              :aria-label="`Check for updates for ${plugin.package} ${plugin.version}`"
              :disabled="busy"
              @click="emit('updates', plugin.origin)"
            >
              <RefreshCw />
            </Button>
            <Button
              size="icon-sm"
              variant="ghost"
              title="Check removal"
              :aria-label="`Remove ${plugin.package} ${plugin.version}`"
              class="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
              :disabled="busy"
              @click="emit('remove', plugin)"
            >
              <Trash2 />
            </Button>
          </div>
        </div>
        <p
          v-if="plugin.providerPin"
          class="mt-2 break-all text-xs sm:ml-14"
        >
          <template v-if="plugin.providerPin.startsWith('google@')">
            Legacy Google connection. Keep this version for existing flows. Use the current service plugin for new accounts.
            <br>
          </template>
          <template v-else-if="plugin.credentialProvider">
            {{ plugin.approvedTypes.length }} of {{ plugin.credentialRequests.length }} types approved.
            <RouterLink
              v-if="plugin.approvedTypes.length"
              class="underline"
              to="/credentials"
            >Manage credentials</RouterLink>
            <br>
          </template>
          <template v-else>
            Requires credential provider
          </template>
          <code>{{ plugin.providerPin }}</code>
        </p>
        <p
          v-if="!plugin.enabled && !plugin.credentialProvider"
          class="mt-2 text-xs text-muted-foreground sm:ml-14"
        >
          Hidden from the node palette. Choose <strong>Manage capabilities → Enable</strong> to add this version.
        </p>
        <details class="group/more mt-3 text-sm sm:ml-14">
          <summary class="flex w-fit cursor-pointer list-none items-center gap-1 rounded text-xs font-medium text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring [&::-webkit-details-marker]:hidden">
            <ChevronRight class="size-3.5 group-open/more:rotate-90" />
            {{ plugin.credentialProvider ? 'Details' : `Nodes and access · ${nodes.length === 1 ? '1 node' : `${nodes.length} nodes`}` }}
          </summary>
          <div
            v-if="!plugin.credentialProvider"
            class="mt-3 flex flex-wrap items-baseline gap-x-3 gap-y-2 text-xs"
          >
            <span class="inline-flex items-center gap-1.5 font-medium text-muted-foreground">
              <Boxes class="size-4" />{{ nodes.length === 1 ? 'Node' : `Nodes (${nodes.length})` }}
            </span>
            <ul
              class="min-w-0 flex-1 basis-52 space-y-2"
              aria-label="Exported nodes"
            >
              <li
                v-for="node in nodes"
                :key="node.kind"
                class="[overflow-wrap:anywhere]"
              >
                <div class="flex flex-wrap items-center gap-2">
                  <span
                    v-if="node.descriptor?.category"
                    class="text-muted-foreground"
                  >Palette → {{ node.descriptor.category }} →</span>
                  <span
                    v-if="node.descriptor"
                    class="text-sm font-medium"
                  >{{ node.descriptor.displayName }}</span>
                  <code class="select-all rounded bg-muted px-1.5 py-0.5">{{ node.id }}</code>
                </div>
                <p
                  v-if="node.descriptor?.description"
                  class="mt-1 text-muted-foreground"
                >
                  {{ node.descriptor.description }}
                </p>
              </li>
            </ul>
          </div>
          <div
            v-if="!plugin.credentialProvider"
            class="mt-3 flex flex-wrap items-center gap-x-5 gap-y-2 text-xs text-muted-foreground"
          >
            <span class="inline-flex items-center gap-1.5"><Globe class="size-4" />{{ plugin.hostsFromCredentials && !plugin.approvedHosts.length ? 'Hosts from credentials' : plugin.tenantHosts ? `Approved hosts: ${plugin.approvedHosts.length}` : plugin.requestedHosts.length ? `Approved hosts: ${plugin.approvedHosts.length}/${plugin.requestedHosts.length}` : 'No network access' }}</span>
            <span
              v-if="plugin.requestsCredential"
              class="inline-flex items-center gap-1.5"
            ><KeyRound class="size-4" />{{ plugin.allowCredential ? 'Credential approved' : 'Credential not approved' }}</span>
            <span
              v-if="plugin.origin?.signed"
              class="inline-flex items-center gap-1.5"
            ><ShieldCheck class="size-4" />Verified signature</span>
            <PluginSize
              v-if="reportsSize"
              :bytes="plugin.compiledSizeBytes"
            />
          </div>
          <ProtectedBindings
            v-if="auth.administrator && plugin.operations.some(op => op.operation.startsWith('protected-'))"
            :key="plugin.installation"
            :plugin="plugin"
          />
          <div
            v-if="plugin.credentialUsage"
            class="mt-3 flex flex-wrap items-baseline gap-x-3 gap-y-2 text-xs"
          >
            <span class="inline-flex items-center gap-1.5 font-medium text-muted-foreground">
              <KeyRound class="size-4" /> Credentials
            </span>
            <div class="min-w-0 flex-1 basis-52 space-y-1.5">
              <p class="text-muted-foreground">
                {{ plugin.credentialUsage.used.toString() }} used in saved flows
                <template v-if="!plugin.requestsCredential">
                  · {{ plugin.credentialUsage.available.toString() }} available
                </template>
              </p>
              <ul
                v-if="plugin.credentialUsage.accounts.length"
                class="flex flex-wrap gap-1.5"
                aria-label="Plugin credentials"
              >
                <li
                  v-for="account in plugin.credentialUsage.accounts"
                  :key="account.id"
                  class="min-w-0"
                >
                  <a
                    class="inline-flex flex-wrap items-baseline gap-x-1.5 rounded-md border px-2 py-1 hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
                    :href="`/credentials?credential=${encodeURIComponent(account.id)}`"
                  >
                    <span class="font-medium [overflow-wrap:anywhere]">{{ account.name }}</span>
                    <span class="text-muted-foreground">{{ account.flowCount === 1n ? '1 flow' : `${account.flowCount} flows` }}</span>
                    <span v-if="account.shared">Shared</span>
                    <span
                      v-if="plugin.requestsCredential ? !plugin.enabled || !plugin.allowCredential : !account.available"
                      class="text-destructive"
                    >Unavailable</span>
                  </a>
                </li>
              </ul>
            </div>
          </div>
          <details class="group mt-3 text-xs">
            <summary class="flex w-fit cursor-pointer list-none items-center gap-1 rounded font-medium text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring [&::-webkit-details-marker]:hidden">
              <ChevronRight class="size-3.5 group-open:rotate-90" /> Package details
            </summary>
            <dl class="mt-2 grid min-w-0 gap-x-4 gap-y-2 rounded-lg bg-muted/50 p-3 [overflow-wrap:anywhere] sm:grid-cols-[auto_minmax(0,1fr)] [&_dt]:font-medium [&_dt]:text-muted-foreground">
              <dt>Full node IDs</dt>
              <dd>
                <code
                  v-for="kind in plugin.kinds"
                  :key="kind"
                  class="block select-all"
                >{{ kind }}</code>
              </dd>
              <dt>Component SHA-256</dt><dd class="select-all font-mono">
                {{ plugin.digest }}
              </dd>
              <template v-if="plugin.origin">
                <template v-if="plugin.origin.instanceName">
                  <dt>Marketplace</dt><dd>{{ plugin.origin.instanceName }} · {{ plugin.origin.transport }} · {{ plugin.origin.baseUrl }}</dd>
                </template>
                <dt>Source tag</dt><dd>{{ plugin.origin.tag }}</dd>
                <dt>Signature</dt><dd>{{ plugin.origin.signed ? 'Verified' : 'Unsigned' }}</dd>
                <dt>Commit</dt><dd class="select-all font-mono">
                  {{ plugin.origin.commit }}
                </dd>
                <dt>Bundle SHA-256</dt><dd class="select-all font-mono">
                  {{ plugin.origin.bundleDigest }}
                </dd>
              </template>
            </dl>
          </details>
        </details>
      </li>
    </ul>
  </div>
</template>
