<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { ChevronRight, ExternalLink } from '@lucide/vue'
import { computed, onMounted, onUnmounted, ref, shallowRef } from 'vue'
import { errorMessage, flowClient, pluginClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { useAppAssistant } from '@/composables/useAppAssistant'
import { upgradeTargets } from '@/composables/usePluginUpdates'
import PluginUpgradeDiagnostic from '@/flow/PluginUpgradeDiagnostic.vue'
import { acceptMove, prepareDraft, ready, saveDraft, type DraftUpgrade } from '@/flow/savedPluginUpgrade'
import type { Mapping } from '@/flow/upgradeMappings'
import type { ListPluginUpgradeFlowsResponse, PluginUpgradeFlow, PluginUpgradePlacement } from '@/gen/wormation/v1/flow_pb'
import type { PluginVersion } from '@/gen/wormation/v1/plugin_pb'
import { useFlowStore } from '@/stores/flows'

const props = defineProps<{ source: PluginVersion; installed: PluginVersion[] }>()
const emit = defineEmits<{ close: []; cleanup: []; manage: [plugin: PluginVersion]; install: []; refresh: [] }>()
const store = useFlowStore()
const { available } = useAppAssistant()
const targets = computed(() => upgradeTargets(props.source, props.installed))
const chosen = ref(targets.value.find(t => t.stable && t.plugin.enabled &&
  props.source.kinds.every(k => t.plugin.kinds.includes(`${k.split('@')[0]}@${t.plugin.version}:${t.plugin.digest}`)))?.plugin.version ?? '')
const target = computed(() => targets.value.find(t => t.plugin.version === chosen.value)?.plugin)
const originChanged = computed(() => {
  const before = props.source.origin
  const after = target.value?.origin
  return before?.repository !== after?.repository || before?.instanceId !== after?.instanceId ||
    before?.sourceId !== after?.sourceId || before?.repositoryId !== after?.repositoryId
})
const useAI = ref(false)
const pin = { package: props.source.package, version: props.source.version, digest: props.source.digest, installation: props.source.installation }
const page = shallowRef<ListPluginUpgradeFlowsResponse>()
const search = ref('')
const filter = ref('')
const cursors = ref([''])
const expanded = ref<{ id: string; offset: number; nodes: PluginUpgradePlacement[] }>()
// A null selection means all placements in this specific draft revision.
const selected = ref(new Map<string, Set<string> | null>())
const drafts = ref<DraftUpgrade[]>([])
type Outcome = { flow: PluginUpgradeFlow; status: string }
const failures = ref<Outcome[]>([])
const results = ref<Outcome[]>([])
const step = ref<'select' | 'review'>('select')
const busy = ref('')
const failure = ref('')
const controller = new AbortController()
const { signal } = controller
const stop = ref(false)
const processingDrafts = ref(false)
const eligible = computed(() => drafts.value.filter(ready))
const missingTypes = computed(() =>
  [props.source, target.value].some(p => p?.enabled && p.kinds.some(k => !store.descriptors.some(t => t.type === k))))
const compilation = computed(() => store.pluginsCompiling && missingTypes.value)

async function loadDescriptors() {
  // Loading the catalog can start a cold compilation after the header has
  // stopped polling. Refresh once more after the server reports completion.
  await store.loadNodeTypes(true)
  if (!missingTypes.value) return
  for (let attempt = 0; attempt < 60 && !stop.value; attempt++) {
    const { compiling } = await pluginClient.getServerInfo({}, { signal })
    if (!compiling) return store.loadNodeTypes(true)
    busy.value = 'Compiling plugins…'
    await new Promise(resolve => window.setTimeout(resolve, 500))
    signal.throwIfAborted()
    await store.loadNodeTypes(true)
    if (!missingTypes.value) return
  }
  if (!stop.value) throw new Error('Plugins are still compiling. Try preparing the migrations again.')
}

function url(f: PluginUpgradeFlow, node?: string) {
  return `/flows/${f.id}${node ? `?focusNode=${encodeURIComponent(node)}` : ''}`
}
function editable(f: PluginUpgradeFlow) {
  return !f.archived && !f.snapshot && f.draftNodes > 0n
}
function selectedNode(f: PluginUpgradeFlow, id: string) {
  const set = selected.value.get(f.id)
  return set === null || !!set?.has(id)
}
function toggle(f: PluginUpgradeFlow, node?: string) {
  const current = selected.value.get(f.id)
  if (!node) {
    if (current !== undefined) selected.value.delete(f.id)
    else if (f.draftNodes <= 100n) selected.value.set(f.id, null)
    return
  }
  const set = current === null ? new Set(expanded.value?.nodes.filter(n => n.draft).map(n => n.id)) : current ?? new Set<string>()
  if (!set.delete(node) && set.size < 100) set.add(node)
  if (set.size) selected.value.set(f.id, set)
  else selected.value.delete(f.id)
}
function resetReview() {
  step.value = 'select'
  drafts.value = []
  failures.value = []
  failure.value = ''
}
async function load(path = ['']) {
  if (busy.value) return
  resetReview()
  page.value = undefined
  selected.value.clear()
  expanded.value = undefined
  busy.value = 'Checking usage…'
  try {
    const data = await flowClient.listPluginUpgradeFlows({
      ...pin, after: path.at(-1), search: search.value.trim(), filter: filter.value,
    }, { signal })
    if (!data.installation || data.installation !== pin.installation) throw new Error('Installation changed. Reload Plugins.')
    cursors.value = path
    page.value = data
  } catch (e) {
    failure.value = ConnectError.from(e).code === Code.Unimplemented
      ? 'Update the server to review multiple drafts. You can still review upgrades in the flow editor.'
      : errorMessage(e)
  } finally { busy.value = '' }
}
async function expand(f: PluginUpgradeFlow, offset = 0) {
  if (busy.value) return
  busy.value = 'Loading nodes…'
  failure.value = ''
  try {
    const data = await flowClient.listPluginUpgradeFlows({ ...pin, flowId: f.id, nodeOffset: offset }, { signal })
    const detail = data.flows[0]
    if (data.installation !== pin.installation || !detail || detail.id !== f.id ||
      detail.draftVersion !== f.draftVersion || detail.publishedVersion !== f.publishedVersion) {
      throw new Error('Usage changed. Check again before selecting nodes.')
    }
    expanded.value = { id: f.id, offset, nodes: detail.nodes }
  } catch (e) { failure.value = errorMessage(e) }
  finally { busy.value = '' }
}
async function prepare() {
  const to = target.value
  const flows = page.value?.flows.filter(f => selected.value.has(f.id))
  if (busy.value || !to?.enabled || !flows?.length || flows.length > 25) return
  resetReview()
  stop.value = false
  processingDrafts.value = true
  results.value = []
  busy.value = 'Checking plugin versions…'
  try {
    await loadDescriptors()
    const types = new Map(store.descriptors.map(t => [t.type, t]))
    for (const [i, flow] of flows.entries()) {
      if (stop.value || signal.aborted) break
      busy.value = `Preparing ${i + 1} of ${flows.length}: ${flow.name}`
      try {
        const draft = await prepareDraft(flow, selected.value.get(flow.id) ?? undefined, props.source, to,
          types, useAI.value && available.value, signal)
        drafts.value.push(draft)
      } catch (e) { failures.value.push({ flow, status: `Preparation failed: ${errorMessage(e)}` }) }
    }
    if (!stop.value) step.value = 'review'
    else resetReview()
  } catch (e) { failure.value = errorMessage(e) }
  finally {
    processingDrafts.value = false
    busy.value = ''
  }
}
async function accept(draft: DraftUpgrade, move: Mapping) {
  if (busy.value) return
  busy.value = 'Checking field mapping…'
  failure.value = ''
  try { await acceptMove(draft, move, signal) }
  catch (e) { failure.value = errorMessage(e) }
  finally { busy.value = '' }
}
async function apply() {
  if (busy.value || !eligible.value.length) return
  stop.value = false
  processingDrafts.value = true
  results.value = [...failures.value]
  for (const [i, draft] of drafts.value.entries()) {
    if (signal.aborted) return
    const { flow } = draft
    let status = 'Skipped'
    if (!stop.value && ready(draft)) {
      busy.value = `Saving ${i + 1} of ${drafts.value.length}: ${flow.name}`
      try {
        const saved = await saveDraft(draft, signal)
        status = `Saved draft v${saved.draftVersion}`
      } catch (e) {
        const code = ConnectError.from(e).code
        status = [Code.FailedPrecondition, Code.Aborted].includes(code) ? `Conflict: ${errorMessage(e)}`
          : `Save could not be confirmed: ${errorMessage(e)}. Check the current revision.`
      }
    }
    results.value.push({ flow, status })
  }
  processingDrafts.value = false
  busy.value = ''
  if (signal.aborted) return
  emit('refresh')
  search.value = filter.value = ''
  await load()
}
onMounted(() => load())
onUnmounted(() => controller.abort())
</script>

<template>
  <Dialog
    open
    @update:open="value => { if (!value && !busy) emit('close') }"
  >
    <DialogContent
      :show-close-button="false"
      class="flex max-h-[92dvh] flex-col gap-0 overflow-hidden p-0 sm:max-w-3xl"
    >
      <DialogHeader class="border-b p-5 text-left">
        <DialogTitle>Upgrade assistant · {{ source.package }}</DialogTitle>
        <DialogDescription class="wrap-anywhere">
          {{ source.version }} ({{ source.digest.slice(0, 12) }}) · {{ source.origin?.repository || 'Uploaded package' }}
          <template v-if="page">
            <br>{{ page.totalNodes }} nodes across {{ page.totalFlows }} flows · {{ page.publishedFlows }} published flows still use this version
          </template>
        </DialogDescription>
      </DialogHeader>
      <div class="min-h-0 space-y-4 overflow-y-auto p-5 text-sm wrap-anywhere">
        <p
          v-if="failure"
          role="alert"
          class="text-destructive"
        >
          {{ failure }}
        </p>
        <div
          v-if="results.length"
          class="space-y-1"
        >
          <h3 class="font-semibold">
            Migration results
          </h3>
          <p
            v-for="r in results"
            :key="r.flow.id"
          >
            <a
              class="underline"
              :href="url(r.flow)"
              target="_blank"
              rel="noopener"
            >{{ r.flow.name }}</a> · {{ r.status }}
          </p>
          <p class="text-muted-foreground">
            Test and publish in the editor. Use Versions to restore a previous draft.
          </p>
        </div>
        <template v-if="page && step === 'select'">
          <fieldset
            :disabled="!!busy"
            class="space-y-2"
          >
            <div class="flex flex-wrap items-center gap-2 font-medium">
              <label for="upgrade-version">Upgrade to</label>
              <select
                id="upgrade-version"
                v-model="chosen"
                class="max-w-full rounded-md border bg-background p-2"
              >
                <option value="">
                  Select an installed version
                </option>
                <option
                  v-for="{ plugin, stable } in targets"
                  :key="plugin.version"
                  :value="plugin.version"
                >
                  {{ plugin.version }} · {{ plugin.digest.slice(0,12) }} {{ stable ? '' : '· Prerelease' }} {{ plugin.enabled ? '' : '· Disabled' }}
                </option>
              </select>
              <Button
                v-if="!targets.length"
                size="sm"
                variant="outline"
                @click="emit('install')"
              >
                Install a newer version
              </Button>
              <Button
                v-if="!source.enabled || target"
                size="sm"
                variant="outline"
                @click="emit('manage', !source.enabled ? source : target ?? source)"
              >
                {{ !source.enabled ? 'Enable source' : target?.enabled ? 'Manage capabilities' : 'Enable target' }}
              </Button>
            </div>
            <p
              v-if="target"
              class="text-muted-foreground"
            >
              {{ originChanged ? 'Origin changed. Verify the source:' : 'Target source:' }}
              {{ target.origin?.instanceName }}
              {{ target.origin?.repository || 'Uploaded package' }}
            </p>
            <p
              v-if="compilation"
              role="status"
            >
              Compiling plugins… Prepare migrations when compilation finishes.
            </p>
            <form
              class="flex flex-wrap gap-2"
              @submit.prevent="load()"
            >
              <input
                v-model="search"
                type="search"
                class="min-w-0 grow rounded-md border px-3"
                placeholder="Search flows by name"
                aria-label="Search flows by name"
              >
              <select
                v-model="filter"
                class="rounded-md border bg-background p-2"
                aria-label="Usage"
              >
                <option value="">
                  All usage
                </option>
                <option value="draft">
                  Draft
                </option>
                <option value="published">
                  Published
                </option>
                <option value="archived">
                  Archived
                </option>
              </select>
              <Button
                type="submit"
                variant="outline"
              >
                Filter
              </Button>
            </form>
          </fieldset>
          <fieldset
            :disabled="!!busy"
            class="divide-y border-y"
          >
            <p
              v-if="!page.flows.length"
              class="py-3"
            >
              {{ page.totalFlows ? 'No matching flows.' : 'No current flows use this version. Check removal for other dependencies.' }}
            </p>
            <div
              v-for="f in page.flows"
              :key="f.id"
              class="py-3"
            >
              <div class="flex items-start gap-3">
                <input
                  type="checkbox"
                  class="mt-1"
                  :aria-label="`Select ${f.name}`"
                  :disabled="!editable(f) || f.draftNodes > 100n"
                  :checked="selected.get(f.id) === null"
                  :indeterminate="!!selected.get(f.id)"
                  @change="toggle(f)"
                >
                <div class="min-w-0 grow">
                  <a
                    :href="url(f)"
                    target="_blank"
                    rel="noopener"
                    class="font-medium hover:underline"
                  >
                    {{ f.folder.length ? f.folder.join(' / ') + ' / ' : '' }}{{ f.name }} <ExternalLink class="inline size-3" />
                  </a>
                  <a
                    v-if="f.archived || f.snapshot"
                    class="ml-2 text-muted-foreground underline"
                    :href="f.archived ? '/flows/archive' : '/library'"
                    target="_blank"
                    rel="noopener"
                  >{{ f.archived ? 'Archived' : 'Package release' }}</a>
                  <p class="text-xs text-muted-foreground">
                    Draft v{{ f.draftVersion }}: {{ f.draftNodes }} nodes
                    <template v-if="f.publishedVersion">
                      · Published v{{ f.publishedVersion }}: {{ f.publishedNodes }} nodes
                    </template>
                  </p>
                  <p v-if="f.draftNodes > 100n">
                    Select up to 100 individual nodes.
                  </p>
                </div>
                <button
                  class="flex items-center gap-1"
                  :aria-expanded="expanded?.id === f.id"
                  @click="expanded?.id === f.id ? expanded = undefined : expand(f)"
                >
                  <ChevronRight
                    class="size-4"
                    :class="{ 'rotate-90': expanded?.id === f.id }"
                  /> Nodes
                </button>
              </div>
              <div
                v-if="expanded?.id === f.id"
                class="mt-2 space-y-2 border-l pl-5"
              >
                <label
                  v-for="n in expanded.nodes"
                  :key="n.id + n.source"
                  class="flex items-start gap-2"
                >
                  <input
                    type="checkbox"
                    class="mt-1"
                    :checked="n.draft && selectedNode(f,n.id)"
                    :disabled="!n.draft || !editable(f) || (!selectedNode(f,n.id) && (selected.get(f.id)?.size ?? 0) >= 100) || (selected.get(f.id) === null && f.placements > 100n)"
                    @change="toggle(f,n.id)"
                  >
                  <span>{{ n.name || n.publishedName || n.id }} · {{ n.id }} · {{ n.source.split('@')[0]?.slice(`tenantpkg.${source.package}.`.length) }}
                    <span v-if="n.draft"> · Draft{{ n.disabled ? ' (disabled)' : '' }}</span>
                    <span v-if="n.published"> · Published {{ n.publishedName !== n.name ? n.publishedName : '' }}{{ n.publishedDisabled ? ' (disabled)' : '' }}</span>
                  </span>
                </label>
                <Button
                  v-if="expanded.offset"
                  variant="outline"
                  size="sm"
                  @click="expand(f, expanded.offset-100)"
                >
                  Previous nodes
                </Button>
                <Button
                  v-if="expanded.offset+100 < f.placements"
                  variant="outline"
                  size="sm"
                  @click="expand(f, expanded.offset+100)"
                >
                  Next nodes
                </Button>
              </div>
            </div>
          </fieldset>
          <div
            v-if="page.next || cursors.length > 1"
            class="flex flex-wrap items-center gap-2"
          >
            <Button
              :disabled="!!busy || cursors.length === 1"
              size="sm"
              variant="outline"
              @click="load(cursors.slice(0,-1))"
            >
              Previous
            </Button>
            <Button
              :disabled="!!busy || !page.next"
              size="sm"
              variant="outline"
              @click="load([...cursors,page.next])"
            >
              Next
            </Button>
            <span class="text-xs text-muted-foreground">Selection applies to this page only.</span>
          </div>
          <label
            v-if="available"
            class="flex items-start gap-2"
          >
            <input
              v-model="useAI"
              type="checkbox"
              class="mt-1"
              :disabled="!!busy"
            >
            <span>Use Flow Assistant for unresolved fields
              <span class="block text-xs text-muted-foreground">Sends field names and types to the tenant model. Values, expressions and credentials stay private. Review each suggested move.</span>
            </span>
          </label>
        </template>
        <template v-else-if="step === 'review'">
          <p>{{ source.version }} → {{ target?.version }} ({{ target?.digest.slice(0,12) }}) · {{ eligible.length }} of {{ selected.size }} drafts ready. Only ready drafts will be saved.</p>
          <p class="text-muted-foreground">
            Test downstream expressions and output shapes before publishing. Structural checks cannot verify runtime behavior.
          </p>
          <p
            v-for="item in failures"
            :key="item.flow.id"
            class="text-destructive"
          >
            {{ item.flow.name }} · {{ item.status }}
          </p>
          <section
            v-for="d in drafts"
            :key="d.flow.id"
            class="space-y-2 border-t pt-3"
          >
            <h3 class="font-semibold">
              <a
                :href="url(d.flow)"
                target="_blank"
                rel="noopener"
                class="underline"
              >{{ [...d.flow.folder,d.flow.name].join(' / ') }} · v{{ d.flow.draftVersion }}</a>
              {{ ready(d) ? ' · Ready' : ' · Skipped' }}
            </h3>
            <PluginUpgradeDiagnostic
              v-for="diag in d.preview?.diagnostics"
              :key="diag.nodeId"
              :diagnostic="diag"
            >
              <a
                :href="url(d.flow,diag.nodeId)"
                target="_blank"
                rel="noopener"
                class="underline"
              >{{ d.names.get(diag.nodeId) }} ({{ diag.nodeId }})</a>
            </PluginUpgradeDiagnostic>
            <details class="text-xs text-muted-foreground">
              <summary class="cursor-pointer">
                Exact node versions
              </summary>
              <p
                v-for="choice in d.selection"
                :key="choice.nodeId"
                class="mt-1 font-mono"
              >
                {{ choice.nodeId }}: {{ choice.source }} → {{ choice.target }}
              </p>
            </details>
            <a
              v-if="!ready(d)"
              :href="url(d.flow)"
              class="inline-block underline"
              target="_blank"
              rel="noopener"
            >Open in editor</a>
            <p v-if="d.guidance">
              {{ d.guidance }}
            </p>
            <p
              v-for="m in d.accepted"
              :key="m.id + m.from"
            >
              Accepted: {{ m.id }} · {{ m.from }} → {{ m.to }} (value retained)
            </p>
            <div
              v-for="m in d.suggestions"
              :key="m.id + m.from"
              class="flex flex-wrap items-center gap-2"
            >
              <span>{{ m.id }} · {{ m.from }}: ••• → {{ m.to }}: •••</span>
              <Button
                size="sm"
                :disabled="!!busy"
                @click="accept(d,m)"
              >
                Accept move
              </Button>
              <Button
                size="sm"
                variant="outline"
                :disabled="!!busy"
                @click="d.suggestions = d.suggestions.filter(item => item !== m)"
              >
                Reject
              </Button>
            </div>
            <p v-if="d.downstream.length">
              Test downstream:
              <a
                v-for="n in d.downstream"
                :key="n.id"
                :href="url(d.flow,n.id)"
                target="_blank"
                rel="noopener"
                class="mr-2 underline"
              >{{ n.name }}</a>
            </p>
          </section>
        </template>
      </div>
      <DialogFooter class="flex-wrap items-center gap-2 border-t p-4">
        <template v-if="busy">
          <span role="status">{{ busy }}</span>
          <Button
            v-if="processingDrafts"
            variant="outline"
            :disabled="stop"
            @click="stop = true"
          >
            Stop after this draft
          </Button>
        </template>
        <template v-else-if="step === 'select'">
          <Button
            variant="ghost"
            @click="emit('close')"
          >
            Keep installed
          </Button>
          <Button
            variant="outline"
            @click="load()"
          >
            Check again
          </Button>
          <Button
            v-if="page"
            variant="outline"
            @click="emit('cleanup')"
          >
            Check removal
          </Button>
          <Button
            :disabled="!selected.size || !source.enabled || !target?.enabled || compilation"
            @click="prepare"
          >
            Prepare migrations ({{ selected.size }})
          </Button>
        </template>
        <template v-else>
          <Button
            variant="ghost"
            @click="emit('close')"
          >
            Keep installed
          </Button>
          <Button
            variant="outline"
            @click="resetReview"
          >
            Change selection
          </Button>
          <Button
            :disabled="!eligible.length"
            @click="apply"
          >
            Apply to selected drafts ({{ eligible.length }})
          </Button>
        </template>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
