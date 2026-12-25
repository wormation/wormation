<script setup lang="ts">
import { CheckCheck, PackageOpen, Sparkles, Upload } from '@lucide/vue'
import { computed, onUnmounted, ref, watch } from 'vue'
import { useAuthStore } from '@/stores/auth'
import { usePluginUpdates } from '@/composables/usePluginUpdates'
import { useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { errorMessage, pluginClient } from '@/api/client'
import PluginProgress from '@/components/PluginProgress.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import PluginRemoval from '@/components/PluginRemoval.vue'
import PluginUpgradeAssistant from '@/components/PluginUpgradeAssistant.vue'
import NativeReferences from '@/components/NativeReferences.vue'
import { create } from '@bufbuild/protobuf'
import { useCuratedPlugins } from '@/composables/useCuratedPlugins'
import CuratedPlugins from '@/components/plugins/CuratedPlugins.vue'
import InstalledPlugins from '@/components/plugins/InstalledPlugins.vue'
import { PluginOriginSchema, type CuratedPlugin, type ListPluginSourcesResponse, type PluginCredentialCandidate, type PluginCredentialRequest, type PluginVersion } from '@/gen/wormation/v1/plugin_pb'
import { lookupReviews } from '@/lib/lookupReviews'
import { useFlowStore } from '@/stores/flows'
import PluginMarketplace from '@/components/PluginMarketplace.vue'
import DevPluginLinks from '@/components/DevPluginLinks.vue'

const removing = ref<PluginVersion>()
const upgrading = ref<PluginVersion>()
const unusedOnly = ref(false)
const removalPin = ref('')
const flowStore = useFlowStore()
const plugins = ref<PluginVersion[]>([])
const loading = ref(true)
const marketplace = ref<InstanceType<typeof PluginMarketplace>>()
const tab = ref('Installed')
const auth = useAuthStore()
const tenant = computed(() => auth.tenantContextStale || auth.switchingTenant ? null : auth.user?.tenantId)
const { catalog, evidence, remember } = usePluginUpdates(plugins, tab)
const curated = useCuratedPlugins()
// A provider and its plugin are approved one after the other.
const activations = ref<PluginVersion[]>([])
const curatedView = ref<InstanceType<typeof CuratedPlugins>>()
function configure(data: ListPluginSourcesResponse | null) {
  catalog.value = data
  if (data?.curatedEnabled && !curated.list.value) void curated.load()
}
function curatedVersions(plugin: CuratedPlugin) {
  void marketplace.value?.updates(create(PluginOriginSchema, {
    repository: plugin.repository, repositoryId: plugin.repositoryId,
  }))
}
const route = useRoute()
const router = useRouter()
const linkedHash = '#linked-directories'
watch(() => route?.hash, (hash, previous) => {
  if (hash === linkedHash) tab.value = 'Development'
  else if (previous === linkedHash && tab.value === 'Development') tab.value = 'Installed'
}, { immediate: true })
watch(tab, value => {
  if (value !== 'Development' && route?.hash === linkedHash) {
    void router.replace({ query: route.query, hash: '' })
  }
})
const hasLinks = ref(false)
const fileInput = ref<HTMLInputElement>()
const busy = ref(false)
const uploadProgress = ref<{ name: string; stage: 'Read file' | 'Upload' }>()
const editing = ref<PluginVersion>()
const reviews = computed(() => lookupReviews(editing.value?.lookupsJson))
const justInstalled = ref(false)
const editOpen = ref(false)
const hosts = ref<string[]>([])
const credential = ref(false)
const approvedTypes = ref<string[]>([])
const approvedOperations = ref<number[]>([])
const candidates = ref<PluginCredentialCandidate[]>([])
const selectedIds = ref<string[]>([])
const installation = ref('')
const signer = ref('')
const acknowledged = ref(false)
const cursor = ref('')
const loadingLinks = ref(false)
const linkError = ref('')
let review = 0
const changes = computed(() => candidates.value.flatMap(candidate => {
  const grant = selectedIds.value.includes(candidate.id)
  return grant === candidate.linked ? [] : [{
    id: candidate.id, revision: candidate.revision, targetType: candidate.targetType, grant,
  }]
}))
function eligible(candidate: PluginCredentialCandidate) {
  const request = editing.value?.credentialRequests.find(r => r.id === candidate.targetType)
  return !!request && !candidate.reason && approvedTypes.value.includes(candidate.targetType)
    && destinationsApproved(request)
    && (approvedOrigin(candidate.origin) || (editing.value?.hostsFromCredentials && !request.origin))
}
function destinationsApproved(request: PluginCredentialRequest) {
  return approvedOrigin(request.origin) && (!request.tokenHost || hosts.value.includes(request.tokenHost))
}
async function loadLinks(plugin: PluginVersion) {
  const current = review
  loadingLinks.value = true
  linkError.value = ''
  try {
    const page = await pluginClient.listPluginCredentials({
      package: plugin.package, version: plugin.version, after: cursor.value,
    })
    if (review !== current) return
    if (installation.value && installation.value !== page.installation) throw new Error('Installation changed. Reopen capabilities.')
    installation.value = page.installation
    signer.value = page.signer
    cursor.value = page.next
    candidates.value.push(...page.candidates)
    selectedIds.value.push(...page.candidates.filter(c => c.linked).map(c => c.id))
  } catch (err) {
    if (review === current) linkError.value = errorMessage(err)
  } finally {
    if (review === current) loadingLinks.value = false
  }
}
const newHost = ref('')
function approvedOrigin(origin: string) {
  // An empty origin means each credential supplies one on an approved host.
  if (origin) return hosts.value.some(host => origin === `https://${host}`)
  return hosts.value.length > 0 || Boolean(editing.value?.hostsFromCredentials)
}
const hostChoices = computed(() => {
  const plugin = editing.value
  return plugin ? [...new Set([...plugin.requestedHosts, ...hosts.value])] : []
})
function addHost() {
  let host = newHost.value.trim().toLowerCase()
  if (host.includes('://')) {
    try {
      host = new URL(host).host
    } catch {
      // The server rejects invalid names with a specific message.
    }
  }
  host = host.replace(/\/.*$/, '').replace(/\.$/, '')
  if (host && !hosts.value.includes(host)) hosts.value.push(host)
  newHost.value = ''
}
const error = ref('')

/** The node name without its package, version and digest. */
function shortKind(plugin: PluginVersion, kind: string) {
  const prefix = `tenantpkg.${plugin.package}.`
  const suffix = `@${plugin.version}:${plugin.digest}`
  return kind.startsWith(prefix) && kind.endsWith(suffix) ? kind.slice(prefix.length, -suffix.length) : kind
}
const installed = computed(() => plugins.value.map(plugin => {
  const nodes = plugin.kinds.map(kind => ({
    kind,
    id: shortKind(plugin, kind),
    descriptor: plugin.enabled ? flowStore.typeMap.get(kind) : undefined,
  }))
  return { plugin, nodes, update: evidence(plugin) }
}))

const reportsSize = ref(false)
let listGeneration = 0
let sizeTimer: number | undefined
onUnmounted(() => {
  listGeneration++
  window.clearTimeout(sizeTimer)
})
// Loading the node catalog compiles enabled plugins in the background. Stop
// after five minutes, because a plugin that fails to compile never gets a size.
function pollSizes(generation: number, attempts = 100) {
  window.clearTimeout(sizeTimer)
  if (!attempts || !reportsSize.value || !plugins.value.some(plugin =>
    plugin.enabled && !plugin.credentialProvider && plugin.compiledSizeBytes === undefined)) return
  sizeTimer = window.setTimeout(async () => {
    try {
      const response = await pluginClient.listPlugins({})
      if (generation !== listGeneration) return
      const sizes = new Map(response.plugins.map(plugin => [plugin.installation, plugin.compiledSizeBytes]))
      for (const plugin of plugins.value) plugin.compiledSizeBytes = sizes.get(plugin.installation)
    } catch {
      // Keep the list and try again.
    }
    if (generation === listGeneration) pollSizes(generation, attempts - 1)
  }, 3000)
}
async function load() {
  const generation = ++listGeneration
  window.clearTimeout(sizeTimer)
  if (tenant.value === null) return
  try {
    const response = await pluginClient.listPlugins({})
    if (generation !== listGeneration) return
    plugins.value = response.plugins
    reportsSize.value = response.reportsCompiledSize
    pollSizes(generation)
    if (plugins.value.some(plugin => plugin.enabled)) {
      // The installed IDs remain useful even if the editor catalog is unavailable.
      void flowStore.loadNodeTypes().catch(() => undefined)
    }
  } catch (failure) {
    if (generation === listGeneration) error.value = errorMessage(failure)
  } finally {
    if (generation === listGeneration) loading.value = false
  }
}

watch(tenant, () => {
  upgrading.value = removing.value = undefined
  catalog.value = undefined
  curated.reset()
  activations.value = []
  plugins.value = []
  loading.value = true
  void load()
}, { immediate: true, flush: 'sync' })

async function perform(action: () => Promise<unknown>) {
  busy.value = true
  error.value = ''
  try {
    await action()
    flowStore.descriptors = []
    await load()
  } catch (failure) {
    error.value = errorMessage(failure)
  } finally {
    busy.value = false
  }
}

async function upload() {
  const input = fileInput.value
  const file = input?.files?.[0]
  if (!input || !file) return
  input.value = ''
  uploadProgress.value = { name: file.name, stage: 'Read file' }
  await perform(async () => {
    if (file.size > 33 * 1024 * 1024) throw new Error('Plugin package exceeds 33 MiB')
    const data: unknown = JSON.parse(await file.text())
    if (!data || typeof data !== 'object' || !('component' in data) || typeof data.component !== 'string'
      || !('manifest' in data) || !data.manifest || typeof data.manifest !== 'object') {
      throw new Error('Expected a .wormation-plugin package with a manifest and a base64 component')
    }
    const component = Uint8Array.from(atob(data.component), (byte) => byte.charCodeAt(0))
    uploadProgress.value = { name: file.name, stage: 'Upload' }
    const { plugin } = await pluginClient.uploadPlugin({ manifestJson: JSON.stringify(data.manifest), component })
    tab.value = 'Installed'
    promptActivation(plugin)
  })
  uploadProgress.value = undefined
}

async function installedCurated(installed: PluginVersion[]) {
  flowStore.descriptors = []
  await load()
  activations.value = installed
  nextActivation()
}
function nextActivation() {
  const plugin = activations.value.shift()
  if (plugin) promptActivation(plugins.value.find(p => p.installation === plugin.installation) ?? plugin)
}
watch(editOpen, isOpen => {
  if (!isOpen) nextActivation()
})
const selectable = computed(() => {
  const plugin = editing.value
  return !!plugin && (plugin.requestedHosts.length + plugin.operations.length + plugin.credentialRequests.length > 0 || plugin.requestsCredential)
})
/** Selects what the version requests. Shared accounts always need an explicit choice. */
function selectRequested() {
  const plugin = editing.value
  if (!plugin) return
  hosts.value = [...new Set([...hosts.value, ...plugin.requestedHosts])]
  approvedOperations.value = plugin.operations.map((_, index) => index)
  approvedTypes.value = plugin.credentialRequests.filter(destinationsApproved).map(request => request.id)
  credential.value = plugin.requestsCredential
}

function promptActivation(plugin: PluginVersion | undefined) {
  if (plugin && !plugin.enabled) open(plugin, true)
  else toast.success('Plugin installed.')
}

function open(plugin: PluginVersion, afterInstall = false) {
  review++
  candidates.value = []
  selectedIds.value = []
  installation.value = signer.value = cursor.value = linkError.value = ''
  acknowledged.value = loadingLinks.value = false
  if (!plugin.credentialProvider && plugin.credentialRequests.length) void loadLinks(plugin)
  justInstalled.value = afterInstall
  editing.value = plugin
  hosts.value = [...plugin.approvedHosts]
  newHost.value = ''
  credential.value = plugin.allowCredential
  approvedTypes.value = [...plugin.approvedTypes]
  approvedOperations.value = plugin.operations.flatMap((op, index) => op.approved ? [index] : [])
  editOpen.value = true
}

async function activate(enabled: boolean) {
  const plugin = editing.value
  if (!plugin) return
  await perform(async () => {
    await pluginClient.setPluginActivation({
      package: plugin.package, version: plugin.version, enabled: enabled && !plugin.credentialProvider,
      ...(plugin.operations.length ? {
        installation: plugin.installation,
        operations: enabled ? plugin.operations.map((op, index) => ({
          kind: op.kind, operation: op.operation, approved: approvedOperations.value.includes(index),
        })) : [],
      } : {}),
      ...(changes.value.length && enabled ? {
        changes: changes.value, installation: plugin.installation || installation.value, acknowledgeUnsigned: acknowledged.value,
      } : {}),
      hosts: enabled ? hosts.value : [], allowCredential: enabled && credential.value,
      approvedTypes: enabled ? plugin.credentialRequests
        .filter(request => approvedTypes.value.includes(request.id) && destinationsApproved(request))
        .map(request => request.id) : [],
    })
    editOpen.value = false
    if (plugin.credentialProvider) toast.success('Provider approvals saved.')
    else if (enabled) toast.success(plugins.value.some(item => item.package === plugin.package && item.version !== plugin.version)
      ? `${plugin.package} enabled. Existing nodes stay pinned. Choose Upgrade assistant on the previous version or review upgrades in the flow editor.`
      : `${plugin.package} enabled. Its nodes are now in the flow editor.`)
  })
}

function remove(plugin: PluginVersion, unused = false) {
  unusedOnly.value = unused
  removalPin.value = unused ? plugin.installation : ''
  removing.value = plugin
  error.value = ''
}
function installNewer(plugin: PluginVersion) {
  upgrading.value = undefined
  if (plugin.origin) marketplace.value?.updates(plugin.origin)
  else tab.value = 'Marketplace'
}
async function reloadPlugins(removed: boolean) {
  if (removed && removing.value) toast.success(`Removed ${removing.value.package} ${removing.value.version}`)
  removing.value = undefined
  flowStore.descriptors = []
  await load()
}
</script>

<template>
  <section class="mx-auto w-full max-w-7xl space-y-5 p-5">
    <div class="flex flex-wrap items-center justify-between gap-2">
      <div>
        <h1 class="text-2xl font-semibold">
          Plugins
        </h1>
        <p class="text-sm text-muted-foreground">
          Connect more services. Plugins add nodes to this tenant's editor.
        </p>
      </div>
      <input
        ref="fileInput"
        type="file"
        accept=".wormation-plugin,.rmplugin,application/json"
        hidden
        @change="upload"
      >
      <div class="flex flex-wrap gap-2">
        <NativeReferences
          v-if="tenant && auth.editor && auth.operator"
          :key="tenant"
        />
        <Button
          variant="outline"
          :disabled="busy"
          @click="fileInput?.click()"
        >
          <Upload /> Upload package
        </Button>
      </div>
    </div>
    <p
      v-if="error"
      role="alert"
      class="rounded-md border border-destructive/30 p-3 text-sm text-destructive"
    >
      {{ error }}
    </p>
    <PluginProgress
      v-if="uploadProgress"
      v-bind="uploadProgress"
    />
    <PluginMarketplace
      v-if="tenant !== null"
      :key="tenant"
      ref="marketplace"
      v-model="tab"
      :installed="plugins"
      :curated="curated.byRepository.value"
      @install-curated="curatedView?.install($event)"
      @catalog="configure"
      @github-update="remember"
      @installed="promptActivation($event); flowStore.descriptors = []; load()"
    >
      <DevPluginLinks
        v-if="flowStore.devLinksEnabled && (tab === 'Development' || tab === 'Installed')"
        :manage="tab === 'Development'"
        @present="hasLinks = $event"
      />
    </PluginMarketplace>
    <p
      v-if="tab === 'Curated' && catalog && !catalog.curatedEnabled"
      class="text-sm text-muted-foreground"
    >
      The plugin catalog is disabled by the operator.
    </p>
    <CuratedPlugins
      v-if="catalog?.curatedEnabled"
      ref="curatedView"
      :curated="curated"
      :installed="plugins"
      :visible="tab === 'Curated'"
      @installed="installedCurated"
      @versions="curatedVersions"
      @manage="open($event)"
      @marketplace="marketplace?.find($event)"
    />
    <div
      v-if="tab === 'Installed' && !loading && !plugins.length && !hasLinks && !error"
      class="rounded-2xl border border-dashed bg-linear-to-br from-primary/10 to-transparent px-5 py-14 text-center"
    >
      <PackageOpen class="mx-auto mb-3 size-8 text-muted-foreground" />
      <h2 class="text-lg font-semibold">
        No plugins installed
      </h2>
      <p class="mx-auto mt-1 max-w-md text-sm text-muted-foreground">
        Start with a plugin that the Wormation team has tested, or browse the community marketplace.
      </p>
      <div class="mt-4 flex flex-wrap justify-center gap-2">
        <Button
          v-if="catalog?.curatedEnabled"
          @click="tab = 'Curated'"
        >
          <Sparkles /> Browse tested plugins
        </Button>
        <Button
          :variant="catalog?.curatedEnabled ? 'outline' : 'default'"
          @click="tab = 'Marketplace'"
        >
          Browse community marketplace
        </Button>
      </div>
    </div>
    <InstalledPlugins
      v-if="tab === 'Installed' && plugins.length"
      :rows="installed"
      :curated="curated.byRepository.value"
      :busy="busy"
      :reports-size="reportsSize"
      @open="open"
      @remove="remove"
      @upgrade="upgrading = $event"
      @updates="marketplace?.updates($event)"
      @install="curatedView?.install($event)"
    />
    <PluginUpgradeAssistant
      v-if="upgrading"
      :source="upgrading"
      :installed="plugins"
      @close="upgrading = undefined"
      @refresh="load"
      @install="installNewer(upgrading)"
      @manage="upgrading = undefined; open($event)"
      @cleanup="remove(upgrading, true); upgrading = undefined"
    />
    <PluginRemoval
      v-if="removing && !editOpen"
      v-model:installation="removalPin"
      :unused-only="unusedOnly"
      :plugin="removing"
      :installed="plugins"
      @manage="open"
      @removed="reloadPlugins(true)"
      @reload="reloadPlugins(false)"
      @close="removing = undefined"
    />
    <Dialog v-model:open="editOpen">
      <DialogContent
        v-if="editing"
        class="flex max-h-[calc(100dvh-2rem)] flex-col gap-0 overflow-hidden p-0 sm:max-w-2xl"
      >
        <DialogHeader class="shrink-0 border-b py-4 pr-12 pl-4 text-left sm:pl-6">
          <DialogTitle class="line-clamp-2 [overflow-wrap:anywhere]">
            {{ justInstalled && !editing.credentialProvider ? `Enable ${editing.package} ${editing.version}?` : `${editing.package} ${editing.version}` }}
          </DialogTitle>
        </DialogHeader>
        <div class="min-h-0 space-y-5 overflow-y-auto overscroll-contain px-4 py-4 [overflow-wrap:anywhere] sm:px-6 [&_input[type=checkbox]]:size-4 [&_input[type=checkbox]]:shrink-0 [&_input[type=checkbox]]:accent-primary">
          <DialogDescription v-if="editing.credentialProvider">
            Approve types to create accounts under Credentials. Grant each plugin access separately.
            Removing approval suspends linked accounts until you restore it.
          </DialogDescription>
          <DialogDescription v-else-if="justInstalled">
            Enable this version to show its nodes in the palette. You can change permissions later under Manage capabilities.
          </DialogDescription>
          <DialogDescription v-else>
            Approve only the capabilities this version needs.
          </DialogDescription>
          <div
            v-if="selectable"
            class="flex flex-wrap items-center justify-between gap-3 rounded-lg border bg-muted/40 p-3 text-sm"
          >
            <span class="min-w-0 flex-1 basis-52">Check the access below. You can select everything this version requests and remove what you do not need.</span>
            <Button
              size="sm"
              variant="outline"
              @click="selectRequested"
            >
              <CheckCheck /> Select all requested
            </Button>
          </div>
          <fieldset
            v-if="editing.requestedHosts.length || editing.tenantHosts"
            class="min-w-0 space-y-2"
          >
            <legend class="text-sm font-semibold">
              HTTP hosts
            </legend>
            <p
              v-if="editing.tenantHosts"
              class="text-sm text-muted-foreground"
            >
              This plugin works with your own services. Add the exact host names it may call, such as
              <code>shop.example.com</code> or <code>ha.example.com:8123</code>.
              Private destinations also require the installation network allowlist.
            </p>
            <label
              v-for="host in hostChoices"
              :key="host"
              class="flex cursor-pointer items-center gap-3 rounded-md border px-3 py-2 text-sm hover:bg-muted/50 has-checked:border-primary/50 has-checked:bg-primary/5"
            >
              <input
                v-model="hosts"
                type="checkbox"
                :value="host"
              >
              {{ host }}
              <span
                v-if="!editing.requestedHosts.includes(host)"
                class="text-xs text-muted-foreground"
              >added by you</span>
            </label>
            <form
              v-if="editing.tenantHosts"
              class="flex gap-2"
              @submit.prevent="addHost"
            >
              <input
                v-model="newHost"
                aria-label="Host name to approve"
                placeholder="shop.example.com"
                class="h-8 min-w-0 flex-1 rounded-md border bg-background px-2 text-sm"
              >
              <Button
                type="submit"
                size="sm"
                variant="outline"
                :disabled="!newHost.trim() || hostChoices.length >= 32"
              >
                Add host
              </Button>
            </form>
          </fieldset>
          <fieldset
            v-if="editing.operations.length"
            class="space-y-2 text-sm"
          >
            <legend class="font-semibold">
              Node permissions
            </legend>
            <p>Uncheck a permission to revoke it. Lookups are optional. Approve only read-only routes whose data flow editors may see.</p>
            <label
              v-for="(op, index) in editing.operations"
              :key="`${op.kind}:${op.operation}`"
              class="flex items-start gap-2"
            >
              <input
                v-model="approvedOperations"
                type="checkbox"
                :value="index"
              >
              <span class="break-all">{{ op.operation }} · {{ shortKind(editing, op.kind) }}</span>
              <span v-if="op.operation === 'binary-upload-form-data'">Send one named file in a form</span>
              <span v-else-if="op.operation === 'binary-upload-raw'">Send the file as the entire request body</span>
              <span v-else-if="op.operation === 'callback-trigger'">Start published flows from an administrator-configured callback</span>
              <span v-else-if="op.operation === 'protected-input'">Send a bound secret to an approved target</span>
              <span v-else-if="op.operation === 'protected-forgejo-v2'">Allow scoped Forgejo actions on upgraded workers</span>
              <span v-else-if="op.operation === 'protected-read'">Read approved public fields without returning secret data</span>
              <span v-else-if="op.operation === 'protected-forgejo-sign'">Sign approved federation requests as a dedicated Forgejo actor</span>
              <span v-else-if="op.operation === 'protected-capture'">Seal a newly issued token into an empty destination</span>
              <span v-else-if="op.operation === 'protected-consume'">Use a sealed credential for the approved verification or runner operation</span>
              <span
                v-else-if="op.operation.startsWith('choices:')"
                class="min-w-0 break-all"
              >{{ reviews.get(`${op.kind}:${op.operation}`) ?? 'Lookup details unavailable. Leave unchecked.' }}</span>
              <span v-else-if="op.operation.startsWith('lookup:repositories:')">Search Forgejo repositories · GET /api/v1/repos/search → data[].full_name</span>
              <span v-else-if="op.operation.startsWith('lookup:branches:')">Read Forgejo branches · GET /api/v1/repos/{owner}/{repo}/branches → name</span>
              <span v-else-if="op.operation.startsWith('lookup:labels:') || op.operation.startsWith('lookup:labelIds:')">Read Forgejo labels · GET /api/v1/repos/{owner}/{repo}/labels → {{ op.operation.startsWith('lookup:labels:') ? 'name' : 'name and ID' }}</span>
              <span v-else-if="op.operation.startsWith('lookup:projects:')">Read projects · GET /api/projects → values[].name and ID</span>
            </label>
          </fieldset>
          <label
            v-if="editing.requestsCredential"
            class="flex items-center gap-2 text-sm"
          >
            <input
              v-model="credential"
              type="checkbox"
            >
            Allow a configured HTTP credential on its exact origin
          </label>
          <fieldset
            v-if="editing.credentialRequests.length"
            class="min-w-0 space-y-2 text-sm"
          >
            <legend class="font-semibold">
              Credential types
            </legend>
            <p class="text-muted-foreground">
              {{ editing.hostsFromCredentials ? 'Each credential can use any public HTTPS service URL.' : 'Approve the destination host before selecting a type.' }}
            </p>
            <label
              v-for="request in editing.credentialRequests"
              :key="request.id"
              class="flex cursor-pointer items-start gap-3 rounded-md border p-3 hover:bg-muted/50 has-checked:border-primary/50 has-checked:bg-primary/5 has-disabled:cursor-default"
            >
              <input
                v-model="approvedTypes"
                class="mt-0.5"
                type="checkbox"
                :value="request.id"
                :disabled="!destinationsApproved(request)"
              >
              <span class="grid min-w-0 gap-1 text-xs leading-relaxed text-muted-foreground">
                <strong class="text-sm font-medium text-foreground">{{ request.label }}</strong>
                <span>{{ request.strategy }}</span>
                <span
                  v-if="request.tokenHost && !hosts.includes(request.tokenHost)"
                  class="font-medium text-foreground"
                >Approve {{ request.tokenHost }} above to allow OAuth token requests.</span>
                <span v-if="request.origin">Destination: {{ request.origin }}</span>
                <span v-else-if="!editing.hostsFromCredentials">Service URL per account on an approved host</span>
                <span>Fields: {{ request.fields.join(', ') }}</span>
                <span v-if="request.bindings.length">Nodes: {{ request.bindings.join('; ') }}</span>
                <span>{{ request.testPath ? `Test: GET ${request.testPath}` : 'No connection test' }}</span>
              </span>
            </label>
            <section
              v-if="candidates.length"
              class="space-y-2"
            >
              <h4 class="font-semibold">
                Reuse existing credentials
              </h4>
              <p class="break-all text-xs">
                SHA-256: {{ editing.digest }} · {{ signer ? `Signing key: ${signer}` : 'Unsigned plugin' }}
              </p>
              <p>Edits affect all linked versions. Uncheck a credential to revoke this version’s access when saving. Dependent runs may fail.</p>
              <label
                v-for="candidate in candidates"
                :key="candidate.id"
                class="flex items-start gap-2 rounded-md border p-3"
              >
                <input
                  v-model="selectedIds"
                  type="checkbox"
                  :value="candidate.id"
                  :disabled="!candidate.linked && !eligible(candidate)"
                >
                <span class="min-w-0 break-words">
                  {{ candidate.name }} · {{ candidate.sourcePackage }} {{ candidate.sourceVersion }}<br>
                  {{ candidate.origin }}
                  <a
                    v-if="candidate.linked"
                    class="block underline"
                    :href="`/credentials?credential=${encodeURIComponent(candidate.id)}`"
                    target="_blank"
                    rel="noopener"
                  >Review flows using this credential</a>
                  <span
                    v-if="!eligible(candidate)"
                    class="block text-muted-foreground"
                  >{{ candidate.reason || 'Approve the matching type and destination to allow access.' }}</span>
                </span>
              </label>
              <label
                v-if="!signer && changes.some(change => change.grant)"
                class="flex gap-2"
              >
                <input
                  v-model="acknowledged"
                  type="checkbox"
                >
                I trust this unsigned version to use the selected credentials.
              </label>
              <p v-if="changes.length > 100">
                Save up to 100 credential changes at a time.
              </p>
            </section>
            <p v-if="loadingLinks">
              Checking saved credentials…
            </p>
            <p
              v-if="linkError"
              role="alert"
            >
              {{ linkError }}
            </p>
            <Button
              v-if="cursor || linkError"
              variant="outline"
              :disabled="loadingLinks"
              @click="loadLinks(editing)"
            >
              {{ linkError ? 'Retry' : 'Load more credentials' }}
            </Button>
          </fieldset>
        </div>
        <div class="shrink-0 border-t bg-muted/30 px-4 py-3 sm:px-6">
          <p
            v-if="error"
            role="alert"
            class="mb-2 max-h-[15dvh] overflow-y-auto text-sm text-destructive [overflow-wrap:anywhere]"
          >
            {{ error }}
          </p>
          <DialogFooter class="flex-row flex-wrap justify-end">
            <Button
              v-if="justInstalled"
              variant="outline"
              :disabled="busy"
              @click="editOpen = false"
            >
              Not now
            </Button>
            <Button
              v-if="editing.enabled"
              variant="outline"
              :disabled="busy"
              @click="activate(false)"
            >
              Disable
            </Button>
            <Button
              :disabled="busy || loadingLinks || changes.length > 100 || (!signer && !acknowledged && changes.some(change => change.grant))"
              @click="activate(true)"
            >
              {{ editing.credentialProvider ? 'Save approvals' : editing.enabled ? 'Save capabilities' : 'Enable' }}
            </Button>
          </DialogFooter>
        </div>
      </DialogContent>
    </Dialog>
  </section>
</template>
