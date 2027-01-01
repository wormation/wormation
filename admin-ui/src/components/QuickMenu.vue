<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { ArrowLeft, FilePenLine, FolderClosed, History, KeyRound, LayoutDashboard, Package, Search, Table2, Workflow, type LucideIcon } from '@lucide/vue'
import { useEventListener } from '@vueuse/core'
import { computed, nextTick, ref, useId, useTemplateRef, watch } from 'vue'
import { START_LOCATION, useRoute, useRouter, type RouteLocationRaw } from 'vue-router'

import { errorMessage, searchClient } from '@/api/client'
import TenantAvatar from '@/components/TenantAvatar.vue'
import { tenantSearchText, type TenantIdentity } from '@/lib/tenantLogos'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { useQuickActions, type QuickAction } from '@/composables/useQuickActions'
import { folderPath } from '@/flow/directory'
import { SearchKind, type SearchResult, type SearchResultGroup } from '@/gen/wormation/v1/search_pb'
import { adminSettingsPath, navigation, visibleAdminSettings } from '@/lib/navigation'
import { useAuthStore } from '@/stores/auth'

type Choice = { key: string; label: string; description?: string } & (
  | { kind: 'action'; action: QuickAction }
  | { kind: 'link'; to: RouteLocationRaw; icon?: LucideIcon }
  | { kind: 'switch' }
  | { kind: 'tenant'; id: string; tenant: TenantIdentity; unavailable: boolean }
)

interface Choices {
  key: string
  label: string
  entries: Choice[]
  hasMore?: boolean
}

type SearchState =
  | { kind: 'idle' | 'loading' }
  | { kind: 'ready'; groups: SearchResultGroup[] }
  | { kind: 'error'; message: string; retryable: boolean }

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
// Session restoration can show the header before the initial page resolves.
// Opening then would immediately close the menu and cancel its search.
const unavailable = computed(() => router.currentRoute.value === START_LOCATION
  || !auth.loggedIn || !!auth.switchingTenant || auth.tenantContextStale)
const page = useQuickActions()
const open = ref(false)
const tenantPicker = ref(false)
const query = ref('')
const filter = ref(SearchKind.UNSPECIFIED)
const activeKey = ref<string>()
const search = ref<SearchState>({ kind: 'idle' })
const switchError = ref('')
const retry = ref(0)
const input = useTemplateRef('input')
const listId = useId()
let restoreFocus: HTMLElement | undefined
let afterClose: (() => void) | undefined

const navigationPaths = new Set(['/flows', '/library', '/tables', '/kv-store', '/dashboards', '/executions', '/credentials', '/variables', '/licenses'])
const kinds = [
  { value: SearchKind.FLOW, label: 'Flows', icon: Workflow, allowed: () => true },
  { value: SearchKind.FOLDER, label: 'Flow folders', icon: FolderClosed, allowed: () => true },
  { value: SearchKind.PACKAGE, label: 'Installed packages', icon: Package, allowed: () => true },
  { value: SearchKind.PACKAGE_DRAFT, label: 'Package drafts', icon: FilePenLine, allowed: () => auth.editor },
  { value: SearchKind.TABLE, label: 'Internal tables', icon: Table2, allowed: () => true },
  { value: SearchKind.DASHBOARD, label: 'Dashboards', icon: LayoutDashboard, allowed: () => true },
  { value: SearchKind.CREDENTIAL, label: 'Credentials', icon: KeyRound, allowed: () => auth.editor },
  { value: SearchKind.EXECUTION, label: 'Executions', icon: History, allowed: () => auth.operator },
]
const visibleKinds = computed(() => kinds.filter(({ allowed }) => allowed()))
const tenantId = computed(() => auth.user?.tenantId)
const canSwitch = computed(() => auth.tenants.some(({ id }) => id !== tenantId.value))
const term = computed(() => query.value.trim())
const normalized = computed(() => term.value.toLocaleLowerCase())
const matches = (label: string) => label.toLocaleLowerCase().includes(normalized.value)

function destination(kind: SearchKind, result: SearchResult): RouteLocationRaw | undefined {
  switch (kind) {
    case SearchKind.FLOW: return { name: 'flow', params: { id: result.id } }
    case SearchKind.FOLDER: return {
      name: 'flows', query: { folder: result.id, subfolders: route.name === 'flows' ? route.query.subfolders : undefined },
    }
    case SearchKind.PACKAGE: return { name: 'library', query: { package: result.id } }
    case SearchKind.PACKAGE_DRAFT: return { name: 'package-draft', params: { name: result.id } }
    case SearchKind.TABLE: return { name: 'internal-table', params: { id: result.id } }
    case SearchKind.DASHBOARD: return { name: 'dashboard', params: { id: result.id } }
    case SearchKind.CREDENTIAL: return { name: 'credentials', query: { credential: result.id } }
    case SearchKind.EXECUTION: return result.flowId ? { name: 'flow', params: { id: result.flowId }, query: { run: result.id } } : undefined
    default: return undefined
  }
}

function describe(kind: SearchKind, result: SearchResult): string {
  if (kind === SearchKind.EXECUTION) {
    const date = new Date(result.executionCreatedAt)
    return [result.executionStatus, Number.isNaN(date.getTime()) ? '' : date.toLocaleString()].filter(Boolean).join(' · ')
  }
  if (kind === SearchKind.PACKAGE || kind === SearchKind.PACKAGE_DRAFT) {
    return result.name === result.id ? '' : result.id
  }
  if (kind === SearchKind.TABLE) return folderPath(result.folderPath) || 'Unfiled'
  return result.folderPath.join(' / ') || result.credentialType
}

const groups = computed<Choices[]>(() => {
  if (tenantPicker.value) {
    return [{
      key: 'tenants',
      label: 'Tenants',
      entries: auth.tenants.filter(t => matches(tenantSearchText(t))).map(t => ({
        key: `tenant:${t.id}`, kind: 'tenant', id: t.id, tenant: t, label: t.name, unavailable: !t.canSwitch || t.id === tenantId.value,
        description: [t.slug, t.id === tenantId.value ? 'Current tenant' : !t.canSwitch ? 'SSO required' : '', t.role, t.description, ...t.tags].filter(Boolean).join(' · '),
      })),
    }]
  }

  const sections: Choices[] = []
  const current = page?.value
  if (current) {
    sections.push({
      key: 'page', label: current.label,
      entries: current.actions.filter((action) => action.available() && matches(action.label))
        .map((action) => ({ key: `action:${action.id}`, label: action.label, kind: 'action', action })),
    })
  }
  sections.push({
    key: 'navigation', label: 'Go to',
    entries: [
      ...navigation.filter((entry) => navigationPaths.has(entry.to) && entry.visible(auth)),
      { to: '/flows/overview', label: 'Flow overview' },
      ...visibleAdminSettings(auth).filter(section => section.path === 'changelog')
        .map(section => ({ to: `${adminSettingsPath}/${section.path}`, label: section.label })),
    ].filter(entry => matches(`Go to ${entry.label}`))
      .map((entry) => ({ key: `go:${entry.to}`, label: `Go to ${entry.label}`, kind: 'link', to: entry.to })),
  })
  if (canSwitch.value && matches('Switch tenant')) {
    sections.push({
      key: 'switch', label: 'Tenant',
      entries: [{ key: 'switch', kind: 'switch', label: 'Switch tenant' }],
    })
  }
  if (search.value.kind === 'ready') {
    for (const { kind, results, hasMore } of search.value.groups) {
      const resource = visibleKinds.value.find(({ value }) => value === kind)
      if (!resource) continue
      sections.push({
        key: `resource:${kind}`, label: resource.label, hasMore,
        entries: results.flatMap((result): Choice[] => {
          const to = destination(kind, result)
          return to ? [{ key: `resource:${kind}:${result.id}`, label: result.name, description: describe(kind, result), kind: 'link', to, icon: resource.icon }] : []
        }),
      })
    }
  }
  return sections.filter(({ entries }) => entries.length)
})

const choices = computed(() => groups.value.flatMap(({ entries }) => entries))
const selectable = computed(() => choices.value.filter((choice) => choice.kind !== 'tenant' || !choice.unavailable))
const selected = computed(() => selectable.value.find(({ key }) => key === activeKey.value)
  ?? (term.value ? selectable.value[0] : undefined))
const optionId = (choice: Choice) => `${listId}-${choice.key}`
const searchCount = computed(() => search.value.kind === 'ready'
  ? search.value.groups.reduce((count, group) => count + group.results.length, 0)
  : 0)

watch([open, tenantPicker, term, filter, tenantId, () => auth.user?.id, () => auth.switchingTenant, () => auth.tenantContextStale, retry],
  ([isOpen, switching, text, kind, expectedTenantId, , switchPending, stale], _, onCleanup) => {
    activeKey.value = undefined
    search.value = { kind: 'idle' }
    if (!isOpen || switching || switchPending || stale || !expectedTenantId || [...text].length < 2) return
    if (new TextEncoder().encode(text).length > 160) {
      search.value = { kind: 'error', message: 'Search terms are limited to 160 UTF-8 bytes.', retryable: false }
      return
    }
    search.value = { kind: 'loading' }
    const abort = new AbortController()
    const timer = window.setTimeout(async () => {
      try {
        const { groups: results } = await searchClient.searchTenant({ query: text, kind, expectedTenantId }, { signal: abort.signal })
        if (!abort.signal.aborted) search.value = { kind: 'ready', groups: results }
      } catch (error) {
        if (abort.signal.aborted) return
        if (ConnectError.from(error).code === Code.FailedPrecondition) {
          auth.tenantContextStale = true
          return
        }
        search.value = { kind: 'error', message: errorMessage(error) || 'Search failed.', retryable: true }
      }
    }, 200)
    onCleanup(() => { window.clearTimeout(timer); abort.abort() })
  }, { flush: 'sync' })

watch([tenantId, () => auth.user?.id, () => auth.tenantContextStale, () => route.fullPath], () => {
  afterClose = undefined
  open.value = false
}, { flush: 'sync' })

function show() {
  if (open.value || unavailable.value
    || document.querySelector('[aria-modal="true"], [role="dialog"][data-state="open"], [role="alertdialog"][data-state="open"]')) return
  restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : undefined
  afterClose = undefined
  query.value = ''
  filter.value = SearchKind.UNSPECIFIED
  tenantPicker.value = false
  switchError.value = ''
  open.value = true
}

useEventListener(window, 'keydown', (event) => {
  if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey
    || event.key.toLowerCase() !== 'k' || event.defaultPrevented || event.isComposing || event.repeat) return
  if (!open.value) show()
  if (open.value) event.preventDefault()
}, { capture: true })

function handleOpen(next: boolean) {
  if (!next && !auth.switchingTenant) open.value = false
}

function focusInput(event?: Event) {
  event?.preventDefault()
  input.value?.focus()
}

function closed(event: Event) {
  event.preventDefault()
  const invoke = afterClose
  afterClose = undefined
  if (restoreFocus?.isConnected && !auth.tenantContextStale) restoreFocus.focus()
  restoreFocus = undefined
  invoke?.()
}

function picker(next: boolean) {
  tenantPicker.value = next
  query.value = ''
  switchError.value = ''
  void nextTick(() => focusInput())
}

function escape(event: Event) {
  if (auth.switchingTenant || tenantPicker.value) {
    event.preventDefault()
    if (!auth.switchingTenant) picker(false)
  }
}

async function switchTenant(id: string) {
  if (auth.switchingTenant || auth.tenantContextStale || !auth.tenants.some((tenant) => tenant.id === id)) return
  switchError.value = ''
  try {
    await auth.switchTenant(id, '/flows')
  } catch (error) {
    switchError.value = errorMessage(error) || 'Could not switch tenants.'
  }
}

function activate(choice: Choice) {
  if (!open.value || auth.switchingTenant || auth.tenantContextStale || !auth.loggedIn) return
  if (choice.kind === 'switch') { picker(true); return }
  if (choice.kind === 'tenant') {
    if (!choice.unavailable) void switchTenant(choice.id)
    return
  }
  const owner = page?.value
  const expectedTenant = tenantId.value
  const expectedRoute = route.fullPath
  afterClose = () => {
    if (auth.tenantContextStale || auth.switchingTenant || tenantId.value !== expectedTenant || route.fullPath !== expectedRoute) return
    if (choice.kind === 'action') {
      if (page?.value === owner && choice.action.available()) void choice.action.run()
    } else {
      void router.push(choice.to)
    }
  }
  open.value = false
}

function keyboard(event: KeyboardEvent) {
  if (event.isComposing || auth.switchingTenant) return
  if (event.key === 'Enter' && selected.value) {
    event.preventDefault()
    if (!event.repeat) activate(selected.value)
  } else if (['ArrowDown', 'ArrowUp'].includes(event.key) && selectable.value.length) {
    event.preventDefault()
    const step = event.key === 'ArrowDown' ? 1 : -1
    const index = selected.value ? selectable.value.indexOf(selected.value) : (step > 0 ? -1 : 0)
    const item = selectable.value[(index + selectable.value.length + step) % selectable.value.length]
    if (item) {
      activeKey.value = item.key
      document.getElementById(optionId(item))?.scrollIntoView({ block: 'nearest' })
    }
  }
}
</script>

<template>
  <Button
    variant="ghost"
    size="icon-sm"
    aria-label="Quick menu"
    aria-haspopup="dialog"
    :aria-expanded="open"
    title="Quick menu (Ctrl/⌘+K)"
    :disabled="unavailable"
    @click="show"
  >
    <Search />
  </Button>
  <Dialog
    :open="open"
    @update:open="handleOpen"
  >
    <DialogContent
      data-quick-menu
      class="h-[min(32rem,calc(100dvh-2rem))] grid-rows-[auto_auto_minmax(0,1fr)] gap-3 sm:max-w-xl"
      @open-auto-focus="focusInput"
      @close-auto-focus="closed"
      @escape-key-down="escape"
    >
      <DialogHeader class="pe-8">
        <DialogTitle>{{ tenantPicker ? 'Switch tenant' : 'Quick menu' }}</DialogTitle>
        <DialogDescription>Active tenant: {{ auth.activeTenant?.name ?? 'Current tenant' }}</DialogDescription>
      </DialogHeader>
      <div class="grid gap-2">
        <div class="flex items-center gap-2">
          <Button
            v-if="tenantPicker"
            variant="ghost"
            size="icon-sm"
            aria-label="Back to quick menu"
            :disabled="!!auth.switchingTenant"
            @click="picker(false)"
          >
            <ArrowLeft />
          </Button>
          <input
            ref="input"
            v-model="query"
            class="h-9 min-w-0 flex-1 rounded-md border border-input bg-background px-3 text-sm focus-visible:outline-2 focus-visible:outline-ring"
            role="combobox"
            aria-autocomplete="list"
            aria-expanded="true"
            :aria-label="tenantPicker ? 'Filter tenants' : 'Find actions or resources'"
            :aria-controls="listId"
            :aria-activedescendant="selected && optionId(selected)"
            :placeholder="tenantPicker ? 'Filter tenants…' : 'Find actions or resources…'"
            :disabled="!!auth.switchingTenant"
            @keydown="keyboard"
          >
          <select
            v-if="!tenantPicker"
            v-model="filter"
            aria-label="Resource kind"
            class="h-9 max-w-36 rounded-md border border-input bg-background px-2 text-sm focus-visible:outline-2 focus-visible:outline-ring"
          >
            <option :value="SearchKind.UNSPECIFIED">
              All
            </option>
            <option
              v-for="{ value, label } in visibleKinds"
              :key="value"
              :value="value"
            >
              {{ label }}
            </option>
          </select>
        </div>
        <div
          role="status"
          class="min-h-5 text-sm text-muted-foreground"
        >
          <template v-if="auth.switchingTenant">
            Switching tenant…
          </template>
          <template v-else-if="search.kind === 'loading'">
            Searching resources…
          </template>
          <template v-else-if="search.kind === 'ready'">
            {{ searchCount ? `${searchCount} resource results` : 'No matching resources.' }}
          </template>
          <template v-else-if="tenantPicker && !choices.length">
            No matching tenants.
          </template>
          <template v-else-if="!tenantPicker && search.kind === 'idle' && !choices.length">
            Type at least two characters to find resources.
          </template>
        </div>
        <div
          v-if="switchError || search.kind === 'error'"
          role="alert"
          class="flex items-center gap-2 text-sm text-destructive"
        >
          {{ switchError || (search.kind === 'error' ? search.message : '') }}
          <Button
            v-if="search.kind === 'error' && search.retryable"
            size="sm"
            variant="outline"
            @click="retry++; focusInput()"
          >
            Retry
          </Button>
        </div>
      </div>
      <div
        :id="listId"
        role="listbox"
        :aria-label="tenantPicker ? 'Tenant choices' : 'Actions and resources'"
        class="min-h-0 overflow-y-auto"
      >
        <div
          v-for="group in groups"
          :key="group.key"
          role="group"
          :aria-label="group.label"
          class="mb-2"
        >
          <p class="px-2 pt-2 pb-1 text-xs font-medium text-muted-foreground">
            {{ group.label }}
          </p>
          <button
            v-for="choice in group.entries"
            :id="optionId(choice)"
            :key="choice.key"
            type="button"
            role="option"
            tabindex="-1"
            :aria-selected="selected?.key === choice.key"
            :aria-current="choice.kind === 'tenant' && choice.id === tenantId ? 'true' : undefined"
            :disabled="!!auth.switchingTenant || (choice.kind === 'tenant' && choice.unavailable)"
            class="flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-start text-sm hover:bg-muted disabled:opacity-70 aria-current:font-semibold aria-selected:bg-accent aria-selected:text-accent-foreground"
            @mousedown.prevent
            @click="activate(choice)"
          >
            <TenantAvatar
              v-if="choice.kind === 'tenant'"
              :tenant="choice.tenant"
              class="size-5"
            />
            <component
              :is="choice.icon"
              v-if="choice.kind === 'link' && choice.icon"
              class="mt-0.5 size-4 shrink-0 text-muted-foreground"
              aria-hidden="true"
            />
            <span class="min-w-0 wrap-anywhere">
              {{ choice.label }}
              <span
                v-if="choice.description"
                class="block text-xs text-muted-foreground"
              >{{ choice.description }}</span>
            </span>
          </button>
          <p
            v-if="group.hasMore"
            class="px-2 pt-1 text-xs text-muted-foreground"
          >
            {{ filter === SearchKind.UNSPECIFIED ? 'More matches. Filter by kind or refine your query.' : 'More matches. Refine your query.' }}
          </p>
        </div>
      </div>
    </DialogContent>
  </Dialog>
</template>
