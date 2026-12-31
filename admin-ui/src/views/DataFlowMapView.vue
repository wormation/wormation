<script setup lang="ts">
import { ArrowLeft, ArrowRight, ChevronDown, ListTree, LoaderCircle, Maximize, Minimize, Pause, Play, RefreshCw, Route, Search, Server, TriangleAlert, Workflow, X } from '@lucide/vue'
import { refDebounced, useEventListener, useFullscreen } from '@vueuse/core'
import { FocusScope } from 'reka-ui'
import { computed, ref, shallowRef, useTemplateRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { flowClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import DataFlowCanvas from '@/flow/DataFlowCanvas.vue'
import DataFlowIcon from '@/flow/DataFlowIcon.vue'
import FlowOverview from '@/flow/FlowOverview.vue'
import { connections, detail, endpointHint, filterOverview, overview, pluginLabel, ports, serviceName, stepLabel, systemKind, systemLabels, systemRoutes, type Connection } from '@/flow/dataFlowMap'
import { useDataFlowPages } from '@/flow/useDataFlowPages'
import type { DataFlowContact, DataFlowGraph, DataFlowWire } from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const panel = useTemplateRef('panel')
const mapContent = useTemplateRef('mapContent')
const sidebar = useTemplateRef('sidebar')
const jump = useTemplateRef('jump')
const showList = ref(true)
function goTo(element: HTMLElement | null) {
  element?.focus({ preventScroll: true })
  element?.scrollIntoView({ block: 'nearest' })
}
const screen = useFullscreen(panel, { autoExit: true })
const expandedWindow = ref(false)
const fullscreen = computed(() => screen.isFullscreen.value || expandedWindow.value)
async function toggleFullscreen() {
  if (expandedWindow.value) expandedWindow.value = false
  else if (screen.isFullscreen.value) await screen.exit()
  else if (!screen.isSupported.value) expandedWindow.value = true
  else {
    // Mobile browsers and embedded deployments may deny the Fullscreen API.
    try {
      await screen.enter()
    } catch {
      expandedWindow.value = true
    }
  }
}
useEventListener('keydown', event => {
  if (event.key === 'Escape' && fullscreen.value && !event.repeat) void toggleFullscreen()
})
const showUses = ref(false)
const selected = ref('')
const preview = ref('')
const stepId = ref('')
const wire = shallowRef<DataFlowWire>()
const query = (key: string) => typeof route.query[key] === 'string' ? route.query[key] : ''
const flowId = computed(() => query('flow'))
const expanded = computed(() => Boolean(flowId.value && (query('steps') === '1' || query('step'))))
const system = computed(() => query('system'))
const activeOnly = computed(() => query('active') === '1')
const pluginsOnly = computed(() => query('plugins') === '1')
const search = ref(query('q'))
const term = refDebounced(search, 250)
watch(() => query('q'), value => { search.value = value })
watch(term, value => {
  if (route.name === 'data-flow-map' && !flowId.value && value === search.value && value !== query('q')) {
    void router.replace({ query: { ...route.query, q: value || undefined } })
  }
})

const { rows: loaded, routesAvailable, cursor, loading, failure, pause, load, refresh } = useDataFlowPages(flowId)
const filters = computed(() => ({
  systemKey: system.value, activeOnly: activeOnly.value, pluginsOnly: pluginsOnly.value, search: query('q'),
}))
const byName = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' })
const matchingRows = computed(() => flowId.value ? loaded.value : filterOverview(loaded.value, filters.value)
  .sort((a, b) => byName.compare(a.name, b.name)))
const routes = computed(() => expanded.value || !routesAvailable.value ? [] : systemRoutes(matchingRows.value))
const connectedOnly = computed(() => !expanded.value && routesAvailable.value && query('connected') === '1')
const rows = computed(() => {
  if (!connectedOnly.value) return matchingRows.value
  // A system can be connected in one flow and used on its own in another.
  const keys = new Set(routes.value.flatMap(r => [r.from.systemKey, r.to.systemKey]))
  return matchingRows.value.flatMap(flow => {
    const contacts = flow.contacts.filter(c => keys.has(c.systemKey))
    return contacts.length ? [{ ...flow, contacts }] : []
  })
})
const showWarnings = ref(false)
const warnings = computed(() => {
  const byMessage = new Map<string, string[]>()
  let count = 0
  for (const { name, warning } of rows.value) {
    if (!warning) continue
    const names = byMessage.get(warning)
    if (names) names.push(name)
    else byMessage.set(warning, [name])
    count++
  }
  return { count, byMessage }
})
const systems = computed(() => connections(rows.value).filter(g => expanded.value || g.system.role !== 'dependency'))
const displays = computed(() => systemLabels(systems.value))
function labels(contact: DataFlowContact) {
  return displays.value.get(contact.systemKey)?.name ?? contact.systemName
}
const systemName = computed(() => {
  if (!system.value) return ''
  for (const row of loaded.value) {
    const contact = row.contacts.find(c => c.systemKey === system.value)
    if (contact) return labels(contact)
  }
  return 'System focus'
})
watch([() => route.fullPath, () => auth.user, () => loaded.value.length === 0], () => {
  if (mapContent.value) mapContent.value.scrollTop = 0
  showWarnings.value = false
  select('')
  showUses.value = !!system.value
  stepId.value = query('step')
})
watch([system, flowId], () => {
  if (!fullscreen.value) panel.value?.scrollIntoView?.({ block: 'start' })
}, { flush: 'post' })

const groups = computed(() => system.value ? systems.value.filter(g => g.system.systemKey === system.value) : systems.value)
const listRoutes = computed(() => routes.value.length > 0 && !showUses.value)
const systemCount = computed(() => new Set(systems.value.filter(g => g.system.role !== 'dependency').map(g => g.system.systemKey)).size)
const unconnected = computed(() => rows.value.filter(row => !row.contacts.some(c => c.role !== 'dependency')))
const flow = computed(() => flowId.value ? loaded.value[0] : undefined)
const graph = computed(() => flow.value && expanded.value ? detail(flow.value) : overview(systems.value, routes.value, system.value, displays.value))
const chosen = computed(() => groups.value.find(group => group.id === selected.value))
const chosenRoute = computed(() => routes.value.find(r => r.id === selected.value))
const highlight = computed(() => {
  if (expanded.value) return wire.value ? selected.value : stepId.value || chosen.value?.system.nodeId || ''
  return chosenRoute.value?.id ?? chosen.value?.system.systemKey ?? ''
})
const selectedGraph = shallowRef<DataFlowGraph>()
const portMessage = ref('')
watch(selected, async (_, __, onCleanup) => {
  const group = chosen.value
  selectedGraph.value = undefined
  portMessage.value = ''
  if (!group || flowId.value || !group.contacts.some(c => c.nodeId)) return
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  portMessage.value = 'Loading ports…'
  try {
    const page = await flowClient.getDataFlowMap({
      flowId: group.flow.id, includeConnections: auth.editor,
    }, { signal: controller.signal })
    if (controller.signal.aborted) return
    const current = page.flows[0]
    if (!current || current.version !== group.flow.version) {
      portMessage.value = 'Published flow changed. Refresh the map.'
      return
    }
    selectedGraph.value = current
    portMessage.value = page.nextCursor ? 'Open the flow to load all ports.' : ''
  } catch {
    if (!controller.signal.aborted) portMessage.value = 'Could not load ports. Open the flow to retry.'
  }
})
const selectedPorts = computed(() => {
  const byNode = new Map<string, string[]>()
  for (const w of (flow.value ?? selectedGraph.value)?.wires ?? []) {
    for (const id of [w.from, w.to]) {
      const entries = byNode.get(id) ?? []
      entries.push(`${w.from}.${w.fromPort} → ${w.to}.${w.toPort}`)
      byNode.set(id, entries)
    }
  }
  return byNode
})
const step = computed(() => flow.value?.steps.find(s => s.id === stepId.value))
const endpoints = computed(() => flow.value?.steps.filter(s => s.id === wire.value?.from || s.id === wire.value?.to) ?? [])
const focused = computed(() => Boolean(system.value || flowId.value))
const filtered = computed(() => Boolean(query('q') || activeOnly.value || pluginsOnly.value || connectedOnly.value))
function reset() {
  search.value = ''
  void router.push({ name: 'data-flow-map' })
}
const empty = computed(() => {
  if (connectedOnly.value && matchingRows.value.length) return 'No routes in this view. Turn off Connected only to see standalone systems.'
  if (rows.value.length) return 'No connected systems.'
  if (filtered.value || focused.value) return 'No matches. Clear the filters or focus to see more flows.'
  return 'No published flows. Publish a flow to see its connections here.'
})

function focus(id: string, via?: Connection) {
  const entry = via?.system.operation === 'On error' ? 'trigger.error' : 'trigger.subflow'
  void router.push({ query: { flow: id, connected: route.query.connected, caller: via?.flow.id, via: via?.system.operation, entry: via && entry } })
}
function toggleSteps() {
  void router.push({ query: { ...route.query, steps: expanded.value ? undefined : '1', step: undefined } })
}
const entries = computed(() => flow.value?.steps.filter(n => n.trigger && n.kind === query('entry')) ?? [])
function direction(g: Connection) {
  if (g.system.role === 'unknown') return 'Direction unknown'
  if (g.system.role === 'dependency') return 'Dependency'
  return g.incoming ? 'Into the flow' : 'Out of the flow'
}
function target(group: Connection) {
  if (group.system.targetFlowId) focus(group.system.targetFlowId, group)
  else if (group.system.role === 'dependency') select(group.id)
  else void router.push({ query: { system: group.system.systemKey, active: route.query.active, plugins: route.query.plugins, connected: route.query.connected } })
}
function select(id: string) {
  preview.value = ''
  stepId.value = ''
  wire.value = undefined
  selected.value = id
}
function pickNode(id: string) {
  if (expanded.value) {
    select('')
    stepId.value = id
  } else if (flow.value) {
    showUses.value = true
    showList.value = true
    select(groups.value.find(g => g.system.systemKey === id)?.id ?? '')
  } else {
    const group = systems.value.find(g => g.system.systemKey === id)
    if (group) target(group)
  }
}
function pickEdge(id: string) {
  select(id)
  if (expanded.value && flow.value) wire.value = flow.value.wires[Number(id.slice(5))]
  else showUses.value = false
}
function nodeLink(row: DataFlowGraph, id: string) {
  return { name: 'flow', params: { id: row.id }, query: id ? { focusNode: id } : {} }
}
function inspect(row: DataFlowGraph, contact: DataFlowContact) {
  if (!expanded.value) {
    void router.push({ query: { flow: row.id, step: contact.nodeId } })
  } else pickNode(contact.nodeId)
}
const adjacent = computed(() => flow.value?.wires.filter(w => w.from === stepId.value || w.to === stepId.value) ?? [])
</script>

<template>
  <FlowOverview>
    <FocusScope
      as-child
      :trapped="fullscreen"
      :loop="fullscreen"
      @mount-auto-focus.prevent
      @unmount-auto-focus.prevent
    >
      <div
        ref="panel"
        class="map-panel flex min-w-0 flex-col gap-3 text-foreground"
        :class="fullscreen ? 'fixed inset-0 z-50 h-dvh overflow-auto overscroll-contain bg-background p-3' : ''"
      >
        <div class="flex flex-wrap items-center gap-2">
          <Button
            v-if="focused"
            class="bg-foreground text-background hover:bg-foreground/85"
            @click="reset"
          >
            <ArrowLeft /> All flows
          </Button>
          <strong v-else-if="fullscreen">Data Flow Map</strong>
          <div
            v-if="system"
            class="flex min-w-0 items-center gap-2 rounded-md bg-primary/10 px-3 py-2 text-sm font-semibold wrap-anywhere"
          >
            <Server class="size-4 shrink-0" />{{ systemName }}
          </div>
          <template v-if="!flowId">
            <div class="relative min-w-0 flex-[1_1_16rem] sm:max-w-sm">
              <Search class="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input
                v-model="search"
                type="search"
                class="pl-9"
                aria-label="Search flows or systems"
                :placeholder="system ? 'Search within this system' : 'Search flows, systems or plugins'"
                :maxlength="200"
              />
            </div>
            <div class="flex flex-wrap items-center gap-3 px-1">
              <label class="flex cursor-pointer items-center gap-2 text-sm">
                <input
                  type="checkbox"
                  class="size-4 accent-primary"
                  :checked="activeOnly"
                  @change="router.push({ query: { ...route.query, active: activeOnly ? undefined : '1' } })"
                >
                Active only
              </label>
              <label class="flex cursor-pointer items-center gap-2 text-sm">
                <input
                  type="checkbox"
                  class="size-4 accent-primary"
                  :checked="pluginsOnly"
                  @change="router.push({ query: { ...route.query, plugins: pluginsOnly ? undefined : '1' } })"
                >
                Plugins only
              </label>
            </div>
          </template>
          <template v-if="flow">
            <div class="min-w-0 wrap-anywhere">
              <h2 class="font-semibold">
                {{ flow.name }} · Published v{{ flow.version }}{{ flow.active ? '' : ' · Inactive' }}
              </h2>
              <p
                v-if="flow.version !== flow.draftVersion"
                class="text-sm text-muted-foreground"
              >
                Node links open draft v{{ flow.draftVersion }}. Removed nodes open the flow.
              </p>
            </div>
            <Button
              variant="outline"
              :aria-pressed="expanded"
              @click="toggleSteps"
            >
              {{ expanded ? 'Systems only' : 'Show steps' }}
            </Button>
            <Button
              v-if="query('caller')"
              variant="outline"
              @click="focus(query('caller'))"
            >
              <ArrowLeft /> Caller · {{ query('via') }}
            </Button>
            <button
              v-for="entry in entries"
              :key="entry.id"
              class="text-sm underline"
              @click="pickNode(entry.id)"
            >
              Entry: {{ entry.name }}
            </button>
          </template>
          <label
            v-if="routesAvailable && !expanded"
            class="flex cursor-pointer items-center gap-2 text-sm"
            title="Hide systems without a route to another visible system"
          >
            <input
              type="checkbox"
              class="size-4 accent-primary"
              :checked="connectedOnly"
              @change="router.push({ query: { ...route.query, connected: connectedOnly ? undefined : '1' } })"
            >
            Connected only
          </label>
          <button
            v-if="!flowId && filtered"
            class="text-sm underline underline-offset-4"
            @click="router.push({ query: { system: system || undefined } })"
          >
            Reset filters
          </button>
          <div class="ml-auto flex items-center gap-2">
            <Button
              variant="outline"
              size="icon"
              title="Refresh"
              aria-label="Refresh"
              :disabled="loading && !cursor"
              @click="refresh"
            >
              <RefreshCw />
            </Button>
            <Button
              variant="outline"
              @click="toggleFullscreen"
            >
              <Minimize v-if="fullscreen" />
              <Maximize v-else />
              {{ fullscreen ? 'Exit full screen' : 'Full screen' }}
            </Button>
          </div>
        </div>
        <div
          ref="mapContent"
          tabindex="-1"
          class="flex flex-col gap-3"
          :class="{ 'min-h-0 flex-1 overflow-y-auto overscroll-contain': fullscreen }"
        >
          <div class="flex flex-wrap items-center gap-x-3 gap-y-2 text-sm">
            <span
              role="status"
              class="flex flex-wrap items-center gap-x-3 gap-y-1 font-medium tabular-nums"
            >
              <span class="inline-flex items-center gap-1.5">
                <Workflow class="size-4 text-[var(--primary-text)]" />
                {{ rows.length }} {{ rows.length === 1 ? 'flow' : 'flows' }}
              </span>
              <span class="inline-flex items-center gap-1.5">
                <Server class="size-4 text-[var(--primary-text)]" />
                {{ systemCount }} {{ systemCount === 1 ? 'system' : 'systems' }}
              </span>
              <span
                v-if="routes.length"
                class="inline-flex items-center gap-1.5"
              >
                <Route class="size-4 text-[var(--primary-text)]" />
                {{ routes.length }} {{ routes.length === 1 ? 'route' : 'routes' }}
              </span>
              <span
                v-if="loading"
                class="ml-1 inline-flex items-center gap-1 text-muted-foreground"
              >
                <LoaderCircle class="size-3 motion-safe:animate-spin" />
                {{ expanded ? 'Loading steps…' : `Loading… ${loaded.length} flows scanned` }}
              </span>
              <span v-else-if="cursor"> · Partial map{{ failure ? '' : ' · Paused' }}</span>
            </span>
            <button
              v-if="warnings.count"
              type="button"
              class="inline-flex items-center gap-1.5 rounded-md bg-warning/10 px-2 py-1 text-xs font-medium hover:bg-warning/20 focus-visible:ring-2 focus-visible:ring-ring"
              :aria-expanded="showWarnings"
              :aria-controls="showWarnings ? 'map-warnings' : undefined"
              @click="showWarnings = !showWarnings"
            >
              <TriangleAlert class="size-4 text-warning" />
              {{ warnings.count }} {{ warnings.count === 1 ? 'warning' : 'warnings' }}
              <ChevronDown
                class="size-3.5"
                :class="{ 'rotate-180': showWarnings }"
              />
            </button>
            <Button
              v-if="cursor && !failure"
              variant="outline"
              size="sm"
              @click="loading ? pause() : load()"
            >
              <Pause v-if="loading" /><Play v-else />
              {{ loading ? 'Pause' : 'Resume' }}
            </Button>
            <div
              v-if="groups.length"
              class="ml-auto"
            >
              <Button
                class="list-toggle"
                variant="outline"
                size="sm"
                :aria-pressed="showList"
                @click="showList = !showList"
              >
                <ListTree /> {{ showList ? 'Hide' : 'Show' }} connections
              </Button>
              <button
                v-if="showList"
                ref="jump"
                class="list-jump inline-flex items-center gap-1 font-medium underline underline-offset-4"
                @click="goTo(sidebar)"
              >
                <ListTree class="size-4" /> Connections ({{ listRoutes ? routes.length : groups.length }})
              </button>
              <Button
                v-else
                class="list-jump"
                size="sm"
                variant="outline"
                @click="showList = true"
              >
                Show connections
              </Button>
            </div>
          </div>
          <div
            v-if="failure"
            role="alert"
            class="space-x-3 text-sm"
          >
            <span>{{ failure }}</span>
            <Button
              variant="outline"
              size="sm"
              @click="load()"
            >
              Retry
            </Button>
          </div>
          <p
            v-if="!routesAvailable && !expanded && rows.length"
            class="text-sm text-muted-foreground"
          >
            System routes are unavailable on this server. Select a flow to inspect its steps.
          </p>
          <dl
            v-if="showWarnings && warnings.count"
            id="map-warnings"
            tabindex="0"
            aria-label="Flow warnings"
            class="max-h-32 shrink-0 space-y-2 overflow-y-auto rounded-md border-l-2 border-warning bg-warning/5 px-3 py-2 text-sm wrap-anywhere"
          >
            <div
              v-for="[message, names] in warnings.byMessage"
              :key="message"
            >
              <dt class="font-medium">
                {{ message }}
              </dt>
              <dd class="text-muted-foreground">
                {{ names.join(', ') }}
              </dd>
            </div>
          </dl>
          <div
            class="map-workspace flex flex-col gap-3"
            :class="{ 'flex-1': fullscreen }"
          >
            <div class="flex min-w-0 flex-1 flex-col gap-2">
              <DataFlowCanvas
                v-if="graph.nodes.length"
                :graph="graph"
                :fullscreen="fullscreen"
                :selection="highlight"
                :preview="preview"
                :steps="expanded"
                @preview="preview = $event"
                @node="pickNode"
                @edge="pickEdge"
                @clear="select('')"
              />
              <div
                v-else-if="loading"
                class="grid min-h-64 place-items-center rounded-lg border bg-muted/20 text-sm"
              >
                Loading published flows…
              </div>
              <p
                v-else-if="!failure && !cursor"
                class="rounded-lg border border-dashed p-8 text-center text-muted-foreground"
              >
                {{ empty }}
              </p>
              <div
                v-if="graph.nodes.length"
                class="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted-foreground"
              >
                <strong class="font-medium text-foreground">Configured data flow</strong>
                <span v-if="expanded">→ Step connection · Output → Input</span>
                <template v-else-if="routes.length">
                  <span>→ Data direction</span>
                  <span v-if="routes.some(r => !r.directed)">┄ Direction unknown</span>
                  <span>Select a line to see contributing flows.</span>
                </template>
                <span v-else-if="routesAvailable && !loading">No routes between distinct systems in this view.</span>
              </div>
            </div>
            <div
              v-if="chosenRoute || chosen || step || wire || (groups.length && showList)"
              ref="sidebar"
              tabindex="-1"
              class="map-sidebar flex min-w-0 flex-col gap-2"
            >
              <button
                class="list-jump inline-flex items-center gap-1 self-start text-sm underline underline-offset-4"
                @click="goTo(jump ?? mapContent)"
              >
                <ArrowLeft class="size-4 rotate-90" /> Back to map
              </button>
              <section
                v-if="chosenRoute || chosen || step || wire"
                :key="selected || stepId"
                aria-label="Selection"
                aria-live="polite"
                class="max-h-64 shrink-0 space-y-2 overflow-auto rounded-xl border border-primary/50 bg-primary/5 p-3 text-sm wrap-anywhere"
              >
                <button
                  aria-label="Close selection"
                  class="float-right ml-2 rounded p-1 hover:bg-muted"
                  @click="select('')"
                >
                  <X class="size-4" />
                </button>
                <template v-if="chosenRoute">
                  <h3 class="flex flex-wrap items-center gap-x-1.5 gap-y-1 font-semibold">
                    <span>{{ labels(chosenRoute.from) }}</span>
                    <ArrowRight
                      v-if="chosenRoute.directed"
                      class="size-4 text-[var(--primary-text)]"
                      aria-label="to"
                    />
                    <span v-else>—</span>
                    <span>{{ labels(chosenRoute.to) }}</span>
                  </h3>
                  <p v-if="!chosenRoute.directed">
                    Configured sequence · Data direction unknown
                  </p>
                  <div
                    v-for="use in chosenRoute.flows.values()"
                    :key="use.flow.id"
                    class="space-y-1 border-t pt-2"
                  >
                    <button
                      class="flex w-full items-center gap-2 text-left font-semibold hover:underline"
                      @click="focus(use.flow.id)"
                    >
                      <Workflow class="size-4 shrink-0 text-[var(--primary-text)]" />
                      <span>{{ use.flow.name }} · v{{ use.flow.version }}</span>
                      <span
                        v-if="!use.flow.active"
                        class="rounded border bg-card px-1.5 py-0.5 text-xs font-medium"
                      >Inactive</span>
                      <ArrowRight class="ml-auto size-4 shrink-0" />
                    </button>
                    <div
                      v-for="(pair, index) in use.pairs"
                      :key="index"
                      class="pl-6 text-xs leading-5"
                    >
                      <button
                        class="text-left hover:underline"
                        @click="inspect(use.flow, pair.from)"
                      >
                        {{ pair.from.nodeName }} ({{ pair.from.operation }})
                      </button>
                      {{ chosenRoute.directed ? '→' : '—' }}
                      <button
                        class="text-left hover:underline"
                        @click="inspect(use.flow, pair.to)"
                      >
                        {{ pair.to.nodeName }} ({{ pair.to.operation }})
                      </button>
                    </div>
                  </div>
                </template>
                <template v-if="chosen">
                  <h3 class="font-semibold">
                    {{ chosen.flow.name }} v{{ chosen.flow.version }} · {{ endpointHint(chosen.system) ? chosen.system.systemName : labels(chosen.system) }}
                  </h3>
                  <p v-if="chosen.flow.version !== chosen.flow.draftVersion">
                    Node links open draft v{{ chosen.flow.draftVersion }}.
                  </p>
                  <p v-if="portMessage">
                    {{ portMessage }}
                  </p>
                  <div
                    v-for="(c, i) in chosen.contacts"
                    :key="i"
                    class="flex flex-wrap items-center gap-3"
                  >
                    <span>{{ c.nodeName }} · {{ c.operation }} · {{ direction(chosen) }}{{ c.status ? ` · ${c.status}` : '' }}</span>
                    <span v-if="c.plugin">{{ pluginLabel(c.plugin) }}</span>
                    <Button
                      v-if="c.nodeId"
                      variant="link"
                      size="sm"
                      @click="inspect(chosen.flow, c)"
                    >
                      Show ports
                    </Button>
                    <RouterLink
                      class="underline"
                      :to="nodeLink(chosen.flow, c.nodeId)"
                    >{{ c.nodeId ? 'Open node' : 'Open flow' }}</RouterLink>
                    <ul
                      v-if="selectedPorts.has(c.nodeId)"
                      class="w-full font-mono text-xs"
                    >
                      <li
                        v-for="port in selectedPorts.get(c.nodeId)"
                        :key="port"
                      >
                        {{ port }}
                      </li>
                    </ul>
                  </div>
                </template>
                <template v-if="step && flow">
                  <h3 class="font-semibold">
                    {{ step.name }} · {{ stepLabel(step) }} {{ step.warning }}
                  </h3>
                  <RouterLink
                    class="underline"
                    :to="nodeLink(flow, step.id)"
                  >Open node</RouterLink>
                </template>
                <template v-if="wire && flow">
                  <h3 class="font-semibold">
                    {{ flow.name }} v{{ flow.version }}
                  </h3>
                  <div
                    v-for="endpoint in endpoints"
                    :key="endpoint.id"
                  >
                    {{ endpoint.name }} · {{ stepLabel(endpoint) }}
                    <RouterLink
                      class="ml-2 underline"
                      :to="nodeLink(flow, endpoint.id)"
                    >Open node</RouterLink>
                  </div>
                </template>
                <p
                  v-for="(w, i) in wire ? [wire] : adjacent"
                  :key="i"
                >
                  {{ w.from }}.{{ w.fromPort }} → {{ w.to }}.{{ w.toPort }}
                </p>
              </section>
              <section
                v-if="groups.length && showList"
                aria-label="Connections"
                class="flex min-h-32 flex-1 flex-col overflow-hidden rounded-xl border bg-card text-card-foreground"
              >
                <div
                  v-if="routes.length"
                  class="flex gap-1 border-b bg-muted/50 p-1 text-sm font-medium"
                >
                  <button
                    class="flex-1 rounded-md py-1.5 aria-pressed:bg-card aria-pressed:shadow-sm"
                    :aria-pressed="listRoutes"
                    @click="showUses = false; select('')"
                  >
                    Routes ({{ routes.length }})
                  </button>
                  <button
                    class="flex-1 rounded-md py-1.5 aria-pressed:bg-card aria-pressed:shadow-sm"
                    :aria-pressed="!listRoutes"
                    @click="showUses = true; select('')"
                  >
                    System uses ({{ groups.length }})
                  </button>
                </div>
                <h2
                  v-else
                  class="border-b bg-muted/50 px-3 py-2 text-sm font-semibold"
                >
                  Connections ({{ groups.length }})
                </h2>
                <ul
                  v-if="listRoutes"
                  :key="route.fullPath"
                  class="divide-y overflow-y-auto text-sm"
                >
                  <li
                    v-for="r in routes"
                    :key="r.id"
                  >
                    <button
                      :aria-pressed="selected === r.id"
                      :class="{ 'bg-primary/10': !selected && preview === r.id }"
                      class="grid w-full grid-cols-[auto_1fr] items-center gap-x-2.5 gap-y-1 p-3 text-left wrap-anywhere hover:bg-muted/40 aria-pressed:bg-primary/10"
                      @mouseenter="preview = r.id"
                      @mouseleave="preview = ''"
                      @focus="preview = r.id"
                      @blur="preview = ''"
                      @click="pickEdge(r.id)"
                    >
                      <DataFlowIcon
                        :kind="systemKind(r.from)"
                        :service="serviceName(r.from)"
                        class="size-6"
                      />
                      <span>{{ labels(r.from) }}</span>
                      <ArrowRight
                        v-if="r.directed"
                        class="size-3.5 rotate-90 justify-self-center text-[var(--primary-text)]"
                      />
                      <span
                        v-else
                        class="h-3.5 justify-self-center border-l border-dashed border-muted-foreground"
                      />
                      <span class="text-xs text-muted-foreground">
                        {{ r.flows.size }} {{ r.flows.size === 1 ? 'flow' : 'flows' }}{{ r.directed ? '' : ' · Direction unknown' }}
                      </span>
                      <DataFlowIcon
                        :kind="systemKind(r.to)"
                        :service="serviceName(r.to)"
                        class="size-6"
                      />
                      <span class="font-medium">{{ labels(r.to) }}</span>
                    </button>
                  </li>
                </ul>
                <ul
                  v-else
                  :key="`uses:${route.fullPath}`"
                  class="divide-y overflow-y-auto text-sm"
                >
                  <li
                    v-for="g in groups"
                    :key="g.id"
                    class="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-2 gap-y-1 p-3 hover:bg-muted/40"
                    :class="{ 'bg-primary/10': selected === g.id }"
                  >
                    <button
                      class="flex items-start gap-2 text-left font-medium wrap-anywhere hover:underline"
                      @click="target(g)"
                    >
                      <DataFlowIcon
                        :kind="systemKind(g.system)"
                        :service="serviceName(g.system)"
                        class="size-6"
                      />
                      <span>
                        {{ labels(g.system) }}
                        <span
                          v-for="label in g.pluginLabels"
                          :key="label"
                          class="block text-xs"
                        >{{ label }}</span>
                        <span
                          v-if="g.system.status && !endpointHint(g.system)"
                          class="block text-xs text-muted-foreground"
                        >{{ g.system.status }}</span>
                      </span>
                    </button>
                    <Button
                      variant="outline"
                      size="sm"
                      class="row-span-2 h-auto min-h-8 max-w-28 gap-1 px-2 whitespace-normal"
                      :aria-description="`${direction(g)}: ${labels(g.system)}, ${g.flow.name}`"
                      :aria-pressed="selected === g.id"
                      @click="select(g.id)"
                    >
                      <ArrowLeft
                        v-if="!g.incoming && g.system.role !== 'unknown'"
                        class="rotate-90"
                      />
                      {{ g.operation }}{{ g.count > 1 ? ` × ${g.count}` : '' }}
                      <ArrowRight
                        v-if="g.incoming"
                        class="rotate-90"
                      />
                    </Button>
                    <button
                      class="flex items-start gap-2 text-left text-xs wrap-anywhere hover:underline"
                      @click="focus(g.flow.id)"
                    >
                      <Workflow class="size-4 shrink-0 text-[var(--primary-text)]" />
                      {{ g.flow.name }} · v{{ g.flow.version }}{{ g.flow.active ? '' : ' · Inactive' }}
                    </button>
                  </li>
                </ul>
              </section>
            </div>
          </div>
          <details v-if="!flowId && !system && unconnected.length">
            <summary class="cursor-pointer">
              Flows without identified connections ({{ unconnected.length }})
            </summary>
            <ul class="divide-y text-sm">
              <li
                v-for="row in unconnected"
                :key="row.id"
                class="py-2"
              >
                <button
                  class="hover:underline"
                  @click="focus(row.id)"
                >
                  {{ row.name }} · v{{ row.version }}{{ row.active ? '' : ' · Inactive' }}
                </button>
              </li>
            </ul>
          </details>
          <details v-if="flow && expanded">
            <summary class="cursor-pointer">
              Steps and ports ({{ flow.steps.length }})
            </summary>
            <ul class="divide-y text-sm">
              <li
                v-for="node in flow.steps"
                :key="node.id"
                class="py-2"
              >
                <button
                  class="hover:underline"
                  @click="pickNode(node.id)"
                >
                  {{ node.name }} · {{ stepLabel(node) }}
                </button>
                {{ node.disabled ? 'Bypassed' : '' }} {{ node.reachable ? '' : 'Unreachable' }} {{ node.warning }}
              </li>
              <li
                v-for="(link, i) in flow.wires"
                :key="`edge-${i}`"
                class="py-2"
              >
                {{ link.from }} · {{ ports(link) }} · {{ link.to }}
              </li>
            </ul>
          </details>
        </div>
      </div>
    </FocusScope>
  </FlowOverview>
</template>

<style scoped>
.map-panel { container-type: inline-size; }
.map-workspace { --map-height: clamp(24rem, 100dvh - 21rem, 64rem); }
.map-sidebar { max-height: max(28rem, 65dvh); }
.list-toggle { display: none; }
@container (min-width: 62rem) {
  .list-jump { display: none; }
  .list-toggle { display: inline-flex; }
  .map-workspace { flex-direction: row; min-height: var(--map-height); }
  .map-sidebar { width: clamp(20rem, 25cqw, 26rem); max-height: none; contain: size; }
}
@container (max-width: 36rem) {
  .map-workspace { --map-height: clamp(22rem, 46dvh, 28rem); }
}
</style>
