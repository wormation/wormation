<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { Activity, ArrowRightLeft, ChevronRight, ExternalLink, KeyRound, Pencil, Plus, Search, Trash2 } from '@lucide/vue'
import { useStorage } from '@vueuse/core'
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { onBeforeRouteLeave, useRoute, useRouter, type LocationQueryRaw } from 'vue-router'
import { toast } from 'vue-sonner'

import { credentialClient, errorMessage } from '@/api/client'
import CredentialEditor from '@/components/CredentialEditor.vue'
import { moveTargets, useCredentialMove } from '@/components/plugins/useCredentialMove'
import SegmentedControl from '@/components/SegmentedControl.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Table, TableBody, TableCell, TableEmpty, TableHead, TableRow } from '@/components/ui/table'
import { useConfirm } from '@/composables/useConfirm'
import FlowDirectoryFolderRow from '@/flow/FlowDirectoryFolderRow.vue'
import FlowIcon from '@/flow/FlowIcon.vue'
import { forgeIcon } from '@/lib/forgeCredentials'
import FlowRowMenu, { type RowAction } from '@/flow/FlowRowMenu.vue'
import { directoryIndent, groupBy } from '@/flow/directory'
import { formatTime } from '@/flow/runview'
import { CredentialOAuthStatus, CredentialSecretStorage, type Credential, type CredentialFlowReference, type CredentialType, type SftpHostKeyApproval } from '@/gen/wormation/v1/credential_pb'
import { notifyError } from '@/lib/errorNotifications'
import { statusStyle } from '@/lib/status'
import { useAuthStore } from '@/stores/auth'

type HostKeyApproval = Pick<SftpHostKeyApproval, 'jobId' | 'fingerprint'>
type OperationStatus =
  | { kind: 'running' | 'waiting' | 'succeeded'; title: string }
  | { kind: 'failed'; title: string; detail: string }
type UsagePage = {
  flows: CredentialFlowReference[]
  nextOffset?: number
  status: 'loading' | 'ready' | 'failed'
}

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const confirm = useConfirm()
const items = ref<Credential[]>([])
const types = ref(new Map<string, CredentialType>())
const expandedTypes = useStorage<string[]>(
  () => `wormation.credentials.expandedTypes:${auth.user?.tenantId}:${auth.user?.id}`,
  [],
  undefined,
  { writeDefaults: false },
)
const collapsedWhileFiltering = reactive(new Set<string>())
const pages = reactive(new Map<string, UsagePage>())
const requests = new Map<string, AbortController>()
const viewOptions = [
  { value: 'folders', label: 'Folders' },
  { value: 'flat', label: 'Flat list' },
]
const keyOptions = [
  { value: 'all', label: 'All key statuses' },
  { value: 'mismatch', label: 'Key mismatch' },
  { value: 'no-mismatch', label: 'No key mismatch' },
]
const usageOptions = [
  { value: 'all', label: 'Any flow usage' },
  { value: 'used', label: 'Used by flows' },
  { value: 'unused', label: 'No flow references' },
]
const storageSources = [
  { value: 'local', source: CredentialSecretStorage.LOCAL, label: 'Stored in Wormation' },
  { value: 'external', source: CredentialSecretStorage.EXTERNAL, label: 'External secret' },
  { value: 'mixed', source: CredentialSecretStorage.MIXED, label: 'Mixed' },
  { value: 'none', source: CredentialSecretStorage.NONE, label: 'No secret stored' },
]
const storageOptions = [{ value: 'all', label: 'Any secret storage' }, ...storageSources]
const open = ref(false)
const editing = ref<Credential>()
const loading = ref(true)
const loadError = ref('')
const deleting = ref(false)
const operationOpen = ref(false)
const operationTitle = ref('')
const operation = ref<OperationStatus>({ kind: 'running', title: 'Starting…' })
const operationAppearance = computed(() => statusStyle(operation.value.kind))
const providerUrl = ref('')
const hostKeyPrompt = ref<{ credential: Credential; approval: HostKeyApproval }>()
let controller: AbortController | undefined
let listRequest: AbortController | undefined
let searchTimer: ReturnType<typeof setTimeout> | undefined

function queryText(key: string) {
  const value = route.query[key]
  return typeof value === 'string' ? value : ''
}

function setQuery(changes: LocationQueryRaw, replace = false) {
  const query = { ...route.query, credential: undefined, ...changes }
  return replace ? router.replace({ query }) : router.push({ query })
}

function setFilter(key: string, value: string | undefined, defaultValue = 'all') {
  void setQuery({ [key]: value && value !== defaultValue ? value : undefined })
}

const view = computed({
  get: () => queryText('view') === 'flat' ? 'flat' : 'folders',
  set: (value) => setFilter('view', value, 'folders'),
})
const search = ref(queryText('q'))
watch(() => queryText('q'), (value) => { search.value = value })
watch(search, (value, _, onCleanup) => {
  if (value === queryText('q')) return
  const timer = setTimeout(() => {
    if (value !== queryText('q')) void setQuery({ q: value || undefined }, true)
  }, 200)
  searchTimer = timer
  onCleanup(() => clearTimeout(timer))
})
// A pending search update must not cancel navigation to a linked flow.
onBeforeRouteLeave(() => clearTimeout(searchTimer))
const query = computed(() => queryText('q').trim().toLocaleLowerCase())
const selectedType = computed(() => queryText('type'))
const keyStatus = computed(() => keyOptions.slice(1).find(({ value }) => value === queryText('key'))?.value)
const usage = computed(() => usageOptions.slice(1).find(({ value }) => value === queryText('usage'))?.value)
const storage = computed(() => storageSources.find(({ value }) => value === queryText('storage')))
const focusedCredential = computed(() => queryText('credential'))
const hasFilters = computed(() => Boolean(query.value || selectedType.value || keyStatus.value || usage.value || storage.value || focusedCredential.value))
const grouped = computed(() => view.value === 'folders' && !focusedCredential.value)
const columnCount = computed(() => auth.administrator ? 5 : 4)

watch([query, selectedType, keyStatus, usage, storage], () => collapsedWhileFiltering.clear())

function typeLabel(type: string) {
  return types.value.get(type)?.displayName || type
}

const availableTypes = computed(() => {
  const available = new Set(items.value.map((item) => item.type))
  if (selectedType.value) available.add(selectedType.value)
  return [...available]
    .map((type) => ({ value: type, label: typeLabel(type) }))
    .sort((a, b) => a.label.localeCompare(b.label) || a.value.localeCompare(b.value))
})
const typeOptions = computed(() => [{ value: 'all', label: 'All types' }, ...availableTypes.value])

const matchingItems = computed(() => items.value.filter((item) => {
  if (focusedCredential.value) return item.id === focusedCredential.value
  if (selectedType.value && item.type !== selectedType.value) return false
  if (keyStatus.value && item.encryptionKeyMismatch !== (keyStatus.value === 'mismatch')) return false
  if (storage.value && item.secretStorage !== storage.value.source) return false
  if (usage.value && (item.flowCount === undefined || (item.flowCount === 0n) !== (usage.value === 'unused'))) return false
  return !query.value
    || item.name.toLocaleLowerCase().includes(query.value)
    || typeLabel(item.type).toLocaleLowerCase().includes(query.value)
}))

watch([focusedCredential, loading], ([id, busy]) => {
  if (id && !busy) document.getElementById(`credential-${id}`)?.focus()
}, { flush: 'post' })

const groups = computed(() => {
  if (!grouped.value) return [{ key: undefined, label: '', credentials: matchingItems.value }]

  const byType = groupBy(matchingItems.value, (item) => item.type)
  return availableTypes.value.flatMap(({ value, label }) => {
    const credentials = byType.get(value)
    return credentials ? [{ key: value, label, credentials }] : []
  })
})

function folderExpanded(key: string) {
  if (hasFilters.value) return !collapsedWhileFiltering.has(key)
  return Array.isArray(expandedTypes.value) && expandedTypes.value.includes(key)
}

function toggleFolder(key: string) {
  const expanded = folderExpanded(key)
  if (hasFilters.value) {
    if (expanded) collapsedWhileFiltering.add(key)
    else collapsedWhileFiltering.delete(key)
    return
  }
  const saved = Array.isArray(expandedTypes.value) ? expandedTypes.value.filter((type) => typeof type === 'string') : []
  expandedTypes.value = expanded ? saved.filter((type) => type !== key) : [...saved, key]
}

const visibleIds = computed(() => new Set(groups.value.flatMap(({ key, credentials }) =>
  !key || folderExpanded(key) ? credentials.map(({ id }) => id) : [],
)))
watch(visibleIds, (ids) => {
  for (const id of pages.keys()) {
    if (!ids.has(id)) closeUsage(id)
  }
})

function clearFilters() {
  search.value = ''
  void setQuery({ q: undefined, type: undefined, key: undefined, usage: undefined, storage: undefined, credential: undefined })
}

function closeUsage(id: string) {
  requests.get(id)?.abort()
  requests.delete(id)
  pages.delete(id)
}

function clearUsage() {
  for (const request of requests.values()) request.abort()
  requests.clear()
  pages.clear()
}

async function loadUsage(item: Credential, offset = 0) {
  if (loading.value || auth.switchingTenant) return
  const id = item.id
  const previous = offset === 0 ? [] : pages.get(id)?.flows ?? []
  const request = new AbortController()
  requests.set(id, request)
  pages.set(id, { flows: previous, nextOffset: offset, status: 'loading' })
  try {
    const result = await credentialClient.listCredentialFlows({ credentialId: id, offset }, { signal: request.signal })
    if (request.signal.aborted) return
    const changed = item.flowCount !== result.flowCount
    item.flowCount = result.flowCount
    if (result.flowCount === 0n) {
      closeUsage(id)
    } else if (changed && offset !== 0) {
      await loadUsage(item)
    } else {
      const seen = new Set(previous.map((flow) => flow.id))
      const flows = [...previous, ...result.flows.filter((flow) => !seen.has(flow.id))]
      pages.set(id, { flows, nextOffset: result.nextOffset, status: 'ready' })
    }
  } catch {
    if (!request.signal.aborted) pages.set(id, { flows: previous, nextOffset: offset, status: 'failed' })
  } finally {
    if (requests.get(id) === request) requests.delete(id)
  }
}

function toggleUsage(item: Credential) {
  if (pages.has(item.id)) closeUsage(item.id)
  else void loadUsage(item)
}

function referenceContext(flow: CredentialFlowReference) {
  if (flow.packageTest) return `Package test snapshot · ${flow.packageName}`
  if (flow.packageVersion) return `${flow.packageName} · ${flow.packageVersion}`
  if (flow.packageName) return `Package draft · ${flow.packageName}`
  if (flow.draft && flow.published) return 'Draft and published'
  return flow.published ? 'Published' : 'Draft'
}

function storageLabel(source: CredentialSecretStorage) {
  return storageSources.find((item) => item.source === source)?.label ?? 'Storage unavailable'
}

function webhookStatusBadge(item: Credential): { label: string; variant: 'secondary' | 'destructive' | 'outline'; title?: string } | undefined {
  switch (item.webhookVerification?.state) {
    case 'pending':
      return { label: 'Verifying secret', variant: 'outline', title: item.webhookVerification.message || 'Waiting for a worker to verify the managed webhook secret.' }
    case 'ready':
      return { label: 'Secret verified', variant: 'secondary', title: item.webhookVerification.message || 'A worker verified the managed webhook secret.' }
    case 'unavailable':
      return { label: 'Secret unavailable', variant: 'destructive', title: item.webhookVerification.message || 'The managed webhook secret could not be verified.' }
    default:
      return undefined
  }
}

async function recheckWebhook(item: Credential) {
  controller?.abort()
  const request = new AbortController()
  controller = request
  const options = { signal: request.signal }
  operationTitle.value = `Recheck ${item.name}`
  operation.value = { kind: 'running', title: 'Starting…' }
  providerUrl.value = ''
  hostKeyPrompt.value = undefined
  operationOpen.value = true
  try {
    const { jobId } = await credentialClient.recheckWebhookCredential({ id: item.id }, options)
    if (request.signal.aborted) return
    for await (const { job } of credentialClient.watchCredentialJob({ jobId }, { ...options, timeoutMs: 30_000 })) {
      if (request.signal.aborted) return
      if (!job) continue
      if (job.status === 'succeeded') {
        operation.value = { kind: 'succeeded', title: 'Webhook secret verified' }
        await load()
        return
      }
      if (job.status === 'failed') {
        operation.value = { kind: 'failed', title: 'Webhook secret check failed', detail: job.error }
        await load()
        return
      }
      operation.value = { kind: 'running', title: 'Waiting for the worker…' }
    }
    throw new Error('The connection to the server closed before a result was received.')
  } catch (err) {
    if (!request.signal.aborted) {
      operation.value = { kind: 'failed', title: 'Webhook secret check failed', detail: errorMessage(err) }
    }
  }
}

function oauthStatusBadge(item: Credential): { label: string; variant: 'secondary' | 'destructive' | 'outline'; title?: string } | undefined {
  switch (item.oauthStatus) {
    case CredentialOAuthStatus.AUTHORIZED:
      return {
        label: 'Connected',
        variant: 'secondary',
        title: item.oauthAuthorizedAt ? `Authorized ${formatTime(item.oauthAuthorizedAt)}` : 'Authorized',
      }
    case CredentialOAuthStatus.NOT_AUTHORIZED:
      return {
        label: 'Not connected',
        variant: 'destructive',
        title: 'Authorize this credential before using it in a flow.',
      }
    case CredentialOAuthStatus.AUTHORIZED_NO_REFRESH:
      return {
        label: 'Connected · no refresh token',
        variant: 'outline',
        title: 'This grant has no refresh token and will require re-authorization when it expires.',
      }
    default:
      return undefined
  }
}

onUnmounted(() => {
  controller?.abort()
  listRequest?.abort()
  clearUsage()
})
watch(() => auth.switchingTenant, (switching, previous) => {
  if (switching) {
    listRequest?.abort()
    clearUsage()
  } else if (previous) {
    // A successful switch reloads the app. A failed switch keeps this tenant.
    void load()
  }
})

async function load() {
  listRequest?.abort()
  const request = new AbortController()
  listRequest = request
  clearUsage()
  loading.value = true
  loadError.value = ''
  try {
    const [credentials, descriptors] = await Promise.all([
      credentialClient.listCredentials({ includeUsage: true }, { signal: request.signal }),
      credentialClient.listCredentialTypes({}, { signal: request.signal }),
    ])
    if (request.signal.aborted) return
    types.value = new Map(descriptors.types.map((type) => [type.type, type]))
    items.value = credentials.credentials.map(item => {
      if (item.editType && !types.value.has(item.type)) types.value.set(item.type, item.editType)
      if (item.type.startsWith('plugin:') && !types.value.get(item.type)?.credentialProvider
        && !item.linkedPluginTypes.includes(item.type) && item.linkedPluginTypes[0]) {
        return { ...item, type: item.linkedPluginTypes[0] }
      }
      return item
    })
  } catch (err) {
    if (!request.signal.aborted) loadError.value = errorMessage(err) || 'Try loading the credentials again.'
  } finally {
    if (listRequest === request) loading.value = false
  }
}

onMounted(load)
const moveCredential = useCredentialMove(load)

function edit(item?: Credential) {
  editing.value = item
  open.value = true
}

function closeOperation(open: boolean) {
  operationOpen.value = open
  if (!open) controller?.abort()
}

async function check(item: Credential, authorize: boolean, approval?: HostKeyApproval) {
  controller?.abort()
  const request = new AbortController()
  controller = request
  const options = { signal: request.signal }
  operationTitle.value = authorize ? `Authorize ${item.name}` : `Test ${item.name}`
  operation.value = { kind: 'running', title: 'Starting…' }
  providerUrl.value = ''
  hostKeyPrompt.value = undefined
  operationOpen.value = true
  const failureTitle = authorize ? 'Authorization failed' : 'Connection test failed'
  try {
    let id: string
    if (authorize) {
      const { authorizationUrl, jobId } = await credentialClient.beginOAuth({ id: item.id }, options)
      if (request.signal.aborted) return
      providerUrl.value = authorizationUrl
      id = jobId
    } else {
      id = item.type.startsWith('plugin:') ? (await credentialClient.testDraftCredential({
        type: item.type, credentialId: item.id, expectedUpdatedAt: item.updatedAt,
      }, options)).jobId : (await credentialClient.testCredential({
        id: item.id,
        sftpHostKeyApproval: approval,
      }, options)).jobId
      if (request.signal.aborted) return
      if (approval) void load()
    }
    for await (const { job } of credentialClient.watchCredentialJob({ jobId: id }, {
      ...options,
      timeoutMs: authorize ? 11 * 60_000 : 90_000,
    })) {
      if (request.signal.aborted) return
      if (!job) continue
      switch (job.status) {
        case 'awaiting_callback':
          operation.value = { kind: 'waiting', title: 'Open the provider and complete authorization.' }
          break
        case 'succeeded':
          operation.value = { kind: 'succeeded', title: authorize ? 'Credential authorized' : 'Connection test passed' }
          providerUrl.value = ''
          if (authorize) void load()
          return
        case 'failed': {
          let detail = job.error
          if (job.sftpHostKeyFingerprint) {
            hostKeyPrompt.value = {
              credential: item,
              approval: { jobId: job.id, fingerprint: job.sftpHostKeyFingerprint },
            }
            detail = 'Verify the fingerprint with your SSH server administrator before trusting this host key.'
          }
          operation.value = { kind: 'failed', title: failureTitle, detail }
          providerUrl.value = ''
          return
        }
        default:
          operation.value = { kind: 'running', title: 'Waiting for the worker…' }
      }
    }
    throw new Error('The connection to the server closed before a result was received.')
  } catch (err) {
    if (!request.signal.aborted) {
      providerUrl.value = ''
      operation.value = { kind: 'failed', title: failureTitle, detail: errorMessage(err) }
    }
  }
}

async function remove(item: Credential) {
  if (deleting.value) return
  deleting.value = true
  try {
    if (!await confirm({
      title: 'Delete this credential?',
      message: `Delete “${item.name}” and its stored secrets?`,
      confirmLabel: 'Delete credential',
      destructive: true,
    })) return
    try {
      await credentialClient.deleteCredential({ id: item.id })
    } catch (err) {
      if (ConnectError.from(err).code !== Code.FailedPrecondition) throw err
      if (!await confirm({
        title: 'This credential is in use',
        message: 'Flows that use this credential will fail until a replacement is selected.',
        confirmLabel: 'Delete anyway',
        destructive: true,
      })) return
      await credentialClient.deleteCredential({ id: item.id, force: true })
    }
    await load()
    toast.success('Credential deleted')
  } catch (err) {
    notifyError('Could not delete credential', { error: err })
  } finally {
    deleting.value = false
  }
}

function rowActions(item: Credential): RowAction[] {
  const actions: RowAction[] = [{
    label: item.encryptionKeyMismatch ? 'Re-enter secrets' : 'Edit',
    icon: item.encryptionKeyMismatch ? KeyRound : Pencil,
    run: () => edit(item),
  }]
  if (!item.encryptionKeyMismatch && (item.type === 'oauth2AuthorizationCode' || types.value.get(item.type)?.authorizationCode)) {
    actions.push({ label: 'Authorize', icon: KeyRound, run: () => check(item, true) })
  }
  if (!item.encryptionKeyMismatch && types.value.get(item.type)?.testable) {
    actions.push({ label: 'Test', icon: Activity, run: () => check(item, false) })
  }
  if (!item.encryptionKeyMismatch && item.webhookVerification && item.webhookVerification.state !== 'local') {
    actions.push({ label: 'Recheck secret', icon: Activity, run: () => recheckWebhook(item) })
  }
  for (const { type, label, linked } of moveTargets(item, types.value)) {
    actions.push(linked
      ? { label: `Move to ${label}`, icon: ArrowRightLeft, run: () => moveCredential(item, type) }
      : {
          label: `Allow ${label}…`, icon: ArrowRightLeft,
          description: 'Opens Plugins. Choose Manage capabilities there.',
          run: () => { void router.push({ name: 'plugins' }) },
        })
  }
  actions.push({ label: 'Delete', icon: Trash2, run: () => remove(item), destructive: true, disabled: deleting.value })
  return actions
}
</script>

<template>
  <section class="p-5">
    <header class="mb-4 flex flex-wrap items-center justify-between gap-3">
      <h1 class="text-2xl font-semibold">
        Credentials
      </h1>
      <div class="flex flex-wrap items-center gap-2">
        <SegmentedControl
          v-model="view"
          :options="viewOptions"
          aria-label="Credentials view"
        />
        <Button
          v-if="auth.administrator"
          @click="edit()"
        >
          <Plus /> New credential
        </Button>
      </div>
    </header>
    <div class="mb-3 space-y-3 rounded-lg border bg-muted/25 p-3">
      <div class="relative w-full sm:max-w-sm">
        <Search
          aria-hidden="true"
          class="pointer-events-none absolute start-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground"
        />
        <Input
          v-model="search"
          type="search"
          class="ps-8"
          aria-label="Search credentials by name or type"
          placeholder="Search by name or type"
          :maxlength="300"
        />
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <SimpleSelect
          :model-value="selectedType || 'all'"
          :options="typeOptions"
          aria-label="Filter by credential type"
          class="w-full sm:w-44"
          @update:model-value="(value) => setFilter('type', value)"
        />
        <SimpleSelect
          :model-value="usage || 'all'"
          :options="usageOptions"
          aria-label="Filter by flow usage"
          class="w-full sm:w-44"
          @update:model-value="(value) => setFilter('usage', value)"
        />
        <SimpleSelect
          :model-value="storage?.value || 'all'"
          :options="storageOptions"
          aria-label="Filter by secret storage"
          class="w-full sm:w-44"
          @update:model-value="(value) => setFilter('storage', value)"
        />
        <SimpleSelect
          :model-value="keyStatus || 'all'"
          :options="keyOptions"
          aria-label="Filter by encryption key status"
          class="w-full sm:w-44"
          @update:model-value="(value) => setFilter('key', value)"
        />
        <Button
          v-if="hasFilters"
          size="sm"
          variant="ghost"
          @click="clearFilters"
        >
          Clear filters
        </Button>
      </div>
    </div>

    <div
      v-if="loadError"
      class="mb-3 flex flex-wrap items-center gap-2 text-sm text-destructive"
      role="alert"
    >
      Could not load credentials. {{ loadError }}
      <Button
        size="sm"
        variant="outline"
        @click="load"
      >
        Retry
      </Button>
    </div>
    <p
      class="mb-2 text-sm text-muted-foreground"
      role="status"
    >
      <template v-if="loading">
        Loading credentials…
      </template>
      <template v-else-if="!loadError">
        <template v-if="hasFilters">
          {{ matchingItems.length }} of
        </template>
        {{ items.length }} {{ items.length === 1 ? 'credential' : 'credentials' }}
      </template>
    </p>

    <Table
      class="sm:table-fixed"
      :aria-busy="loading"
    >
      <colgroup class="max-sm:hidden">
        <col>
        <col class="w-[23%]">
        <col class="w-[23%]">
        <col class="w-[22%]">
        <col
          v-if="auth.administrator"
          class="w-12"
        >
      </colgroup>
      <template
        v-for="group in groups"
        :key="group.key ?? 'flat'"
      >
        <TableBody
          v-if="group.credentials.length"
          class="border-b last:border-b-0"
        >
          <FlowDirectoryFolderRow
            v-if="group.key"
            :name="group.label"
            :depth="0"
            :expanded="folderExpanded(group.key)"
            :drop-active="false"
            :colspan="columnCount - 1"
            :hint="`${group.credentials.length} ${group.credentials.length === 1 ? 'credential' : 'credentials'}`"
            @toggle="toggleFolder(group.key)"
          />
          <template v-if="!group.key || folderExpanded(group.key)">
            <TableRow
              class="hidden sm:table-row"
              :class="{ 'bg-muted/25 text-xs [&>th]:h-8': grouped }"
            >
              <TableHead
                scope="col"
                :style="{ paddingInlineStart: directoryIndent(grouped ? 1 : 0) }"
              >
                Name
              </TableHead>
              <TableHead scope="col">
                Secret storage
              </TableHead>
              <TableHead scope="col">
                Flow usage
              </TableHead>
              <TableHead scope="col">
                Updated
              </TableHead>
              <TableHead
                v-if="auth.administrator"
                scope="col"
              >
                <span class="sr-only">Actions</span>
              </TableHead>
            </TableRow>
            <template
              v-for="item in group.credentials"
              :key="item.id"
            >
              <TableRow
                :id="`credential-${item.id}`"
                :tabindex="focusedCredential === item.id ? -1 : undefined"
                class="grid grid-cols-[minmax(0,1fr)_auto] items-start sm:table-row"
                :style="{ '--credential-indent': directoryIndent(grouped ? 1 : 0) }"
              >
                <TableCell class="col-start-1 ps-(--credential-indent) font-medium whitespace-normal wrap-anywhere max-sm:pb-0">
                  <div class="flex flex-wrap items-center gap-2">
                    <component
                      :is="forgeIcon(item.type)"
                      v-if="forgeIcon(item.type)"
                      class="size-4"
                      aria-hidden="true"
                    />
                    <span>{{ item.name }}</span>
                    <span
                      v-if="item.type.startsWith('plugin:devlink.') && !types.has(item.type)"
                      class="text-xs text-destructive"
                    >Needs update</span>
                    <Badge
                      v-if="oauthStatusBadge(item)"
                      :variant="oauthStatusBadge(item)!.variant"
                      :title="oauthStatusBadge(item)!.title"
                    >
                      {{ oauthStatusBadge(item)!.label }}
                    </Badge>
                    <Badge
                      v-if="webhookStatusBadge(item)"
                      :variant="webhookStatusBadge(item)!.variant"
                      :title="webhookStatusBadge(item)!.title"
                    >
                      {{ webhookStatusBadge(item)!.label }}
                    </Badge>
                  </div>
                  <p
                    v-if="!grouped"
                    class="text-xs font-normal text-muted-foreground"
                  >
                    {{ typeLabel(item.type) }}
                  </p>
                  <p
                    v-if="item.encryptionKeyMismatch"
                    class="text-xs font-normal text-destructive"
                  >
                    Encryption key mismatch
                  </p>
                </TableCell>
                <TableCell class="col-start-1 max-sm:ps-(--credential-indent) max-sm:pb-0">
                  <Badge
                    variant="outline"
                    :title="item.secretStorage === CredentialSecretStorage.MIXED ? 'Some fields are stored in Wormation and others use external secrets.' : undefined"
                  >
                    {{ storageLabel(item.secretStorage) }}
                    <span
                      v-if="item.secretStorage === CredentialSecretStorage.MIXED"
                      class="sr-only"
                    >: some fields are stored in Wormation and others use external secrets.</span>
                  </Badge>
                </TableCell>
                <TableCell class="col-start-1 text-muted-foreground max-sm:ps-(--credential-indent) max-sm:pb-0">
                  <span v-if="item.flowCount === undefined">Usage unavailable</span>
                  <span v-else-if="item.flowCount === 0n">No flow references</span>
                  <Button
                    v-else
                    size="sm"
                    variant="ghost"
                    class="-ms-2"
                    :disabled="loading || !!auth.switchingTenant"
                    :aria-label="`${item.flowCount} ${item.flowCount === 1n ? 'flow' : 'flows'} using ${item.name}`"
                    :aria-expanded="pages.has(item.id)"
                    @click="toggleUsage(item)"
                  >
                    <ChevronRight
                      aria-hidden="true"
                      :class="{ 'rotate-90': pages.has(item.id) }"
                    />
                    {{ item.flowCount }} {{ item.flowCount === 1n ? 'flow' : 'flows' }}
                  </Button>
                </TableCell>
                <TableCell class="col-start-1 whitespace-normal max-sm:ps-(--credential-indent) max-sm:text-xs max-sm:text-muted-foreground">
                  <span class="sm:hidden">Updated </span>{{ formatTime(item.updatedAt) }}
                </TableCell>
                <TableCell
                  v-if="auth.administrator"
                  class="col-start-2 row-start-1 text-right"
                >
                  <FlowRowMenu
                    :label="`Actions for credential ${item.name}`"
                    :actions="rowActions(item)"
                  />
                </TableCell>
              </TableRow>
              <template v-if="pages.has(item.id)">
                <TableRow
                  v-for="flow in pages.get(item.id)?.flows ?? []"
                  :key="flow.id"
                  class="bg-muted/25"
                >
                  <TableCell
                    :colspan="columnCount"
                    :style="{ paddingInlineStart: directoryIndent(grouped ? 2 : 1) }"
                    class="whitespace-normal wrap-anywhere"
                  >
                    <div class="flex flex-wrap items-baseline gap-x-3 gap-y-1">
                      <RouterLink
                        :to="{ name: 'flow', params: { id: flow.id } }"
                        class="inline-flex min-w-0 items-center gap-1.5 font-medium text-primary-text hover:underline"
                      >
                        <FlowIcon />
                        <span class="min-w-0">{{ flow.name }}</span>
                      </RouterLink>
                      <span class="text-xs text-muted-foreground">{{ referenceContext(flow) }}</span>
                      <Badge
                        v-if="flow.archived || (!flow.active && !flow.packageName)"
                        variant="secondary"
                      >
                        {{ flow.archived ? 'Archived' : 'Inactive' }}
                      </Badge>
                    </div>
                  </TableCell>
                </TableRow>
                <TableRow
                  v-if="pages.get(item.id)?.status !== 'ready' || pages.get(item.id)?.nextOffset !== undefined"
                  class="bg-muted/25"
                >
                  <TableCell
                    :colspan="columnCount"
                    :style="{ paddingInlineStart: directoryIndent(grouped ? 2 : 1) }"
                    class="whitespace-normal"
                  >
                    <span
                      v-if="pages.get(item.id)?.status === 'loading'"
                      class="text-muted-foreground"
                      role="status"
                    >Loading flows…</span>
                    <template v-else>
                      <span
                        v-if="pages.get(item.id)?.status === 'failed'"
                        class="me-2 text-destructive"
                        role="alert"
                      >Could not load flows.</span>
                      <Button
                        size="sm"
                        variant="outline"
                        @click="loadUsage(item, pages.get(item.id)?.nextOffset)"
                      >
                        {{ pages.get(item.id)?.status === 'failed' ? 'Retry' : 'Load more' }}
                      </Button>
                    </template>
                  </TableCell>
                </TableRow>
              </template>
            </template>
          </template>
        </TableBody>
      </template>
      <TableBody v-if="!loading && !loadError && !matchingItems.length">
        <TableEmpty :colspan="columnCount">
          {{ focusedCredential ? 'This credential is no longer available.' : items.length ? 'No credentials match your filters.' : 'No credentials yet.' }}
          <template v-if="!items.length && auth.administrator">
            Add one to use it in a flow.
          </template>
        </TableEmpty>
      </TableBody>
    </Table>
    <CredentialEditor
      v-model:open="open"
      :credential="editing"
      @saved="load"
    />
    <Dialog
      :open="operationOpen"
      @update:open="closeOperation"
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{{ operationTitle }}</DialogTitle>
          <DialogDescription>Credential operations are performed by a worker.</DialogDescription>
        </DialogHeader>
        <div
          role="status"
          class="flex items-start gap-3 rounded-lg border border-current/20 p-4 text-sm"
          :class="operationAppearance.badge"
        >
          <component
            :is="operationAppearance.icon"
            aria-hidden="true"
            class="size-5 shrink-0"
            :class="[operationAppearance.color, { 'motion-safe:animate-spin': operationAppearance.spin }]"
          />
          <div class="min-w-0 text-foreground">
            <p class="font-semibold">
              {{ operation.title }}
            </p>
            <p
              v-if="operation.kind === 'failed' && operation.detail"
              class="mt-1 wrap-anywhere"
            >
              {{ operation.detail }}
            </p>
          </div>
        </div>
        <dl
          v-if="hostKeyPrompt"
          class="grid gap-1 rounded-md border p-3 text-sm"
        >
          <dt class="font-medium">
            Host
          </dt>
          <dd class="break-all">
            {{ hostKeyPrompt.credential.publicMeta.host }} (port {{ hostKeyPrompt.credential.publicMeta.port || '22' }})
          </dd>
          <dt class="mt-2 font-medium">
            SHA256 fingerprint
          </dt>
          <dd class="font-mono break-all">
            {{ hostKeyPrompt.approval.fingerprint }}
          </dd>
        </dl>
        <DialogFooter>
          <Button
            variant="outline"
            @click="closeOperation(false)"
          >
            Close
          </Button>
          <Button
            v-if="hostKeyPrompt"
            @click="check(hostKeyPrompt.credential, false, hostKeyPrompt.approval)"
          >
            Trust host key and retest
          </Button>
          <Button
            v-if="providerUrl"
            as="a"
            :href="providerUrl"
            target="_blank"
            rel="noopener noreferrer"
          >
            <ExternalLink aria-hidden="true" /> Open provider
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  </section>
</template>
