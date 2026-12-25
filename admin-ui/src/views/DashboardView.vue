<script setup lang="ts">
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Clock,
  Copy,
  GripVertical,
  HelpCircle,
  Loader2,
  Maximize2,
  Pencil,
  Plus,
  RefreshCw,
  Save,
  Settings2,
  Table2,
  Trash2,
} from '@lucide/vue'
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { onBeforeRouteLeave, useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { dashboardClient, errorMessage } from '@/api/client'
import { supportsDefinition } from '@/components/dashboards/chartTypes'
import DashboardChart from '@/components/dashboards/DashboardChart.vue'
import DashboardPanelEditor from '@/components/dashboards/DashboardPanelEditor.vue'
import DashboardPanelPicker from '@/components/dashboards/DashboardPanelPicker.vue'
import DashboardTextEditor from '@/components/dashboards/DashboardTextEditor.vue'
import DashboardTable from '@/components/dashboards/DashboardTable.vue'
import RichTextBody from '@/components/RichTextBody.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { PanelQueryStatus } from '@/gen/wormation/v1/dashboard_pb'
import {
  clonePanel,
  COMMON_TIME_ZONES,
  errorSummary,
  HEIGHT_OPTIONS,
  panelBodyHeightPx,
  rangeFromQuery,
  rangeToQuery,
  REFRESH_OPTIONS,
  snapPanelHeightPx,
  snapPanelWidth,
  TIME_RANGE_PRESETS,
  WIDTH_OPTIONS,
  widthSpanClass,
  type DashboardDefinition,
  type DashboardPanel,
  type Panel,
  type PanelHeight,
  type PanelWidth,
  type QueryResult,
  type TimeRange,
  type TimeRangePreset,
} from '@/lib/dashboards'
import { definitionVersion } from '@/lib/dashboardExpressions'
import { useAuthStore } from '@/stores/auth'

const props = defineProps<{ id: string }>()

const route = useRoute()
const router = useRouter()
const auth = useAuthStore()

const loading = ref(true)
const name = ref('')
const description = ref('')
const revision = ref(1)
const definition = ref<DashboardDefinition>({
  version: 1,
  default_range: { kind: 'last_7d' },
  panels: [],
})
const savedSnapshot = ref('')
const editMode = ref(false)
const saving = ref(false)
const conflictOpen = ref(false)
const settingsOpen = ref(false)
const lastRefreshed = ref<Date>()

const activeRange = ref<TimeRange>({ kind: 'last_7d' })
const customStart = ref('')
const customEnd = ref('')
// Native date pickers have millisecond precision. Keep the original URL strings
// until a user edits that endpoint, including sub-millisecond bucket boundaries.
function pickerValue(instant: string) {
  const date = new Date(instant)
  return Number.isFinite(date.getTime()) ? date.toISOString().slice(0, -1) : ''
}

function updateEndpoint(endpoint: 'start' | 'end', value: string | number) {
  const date = new Date(`${value}Z`)
  const iso = Number.isFinite(date.getTime()) ? date.toISOString() : ''
  if (endpoint === 'start') customStart.value = iso
  else customEnd.value = iso
}
const refreshSeconds = ref<number>(0)

interface PanelState {
  loading: boolean
  result?: QueryResult
  errorKind?: string
  errorMessage?: string
  page: number
}
const panelStates = reactive<Record<string, PanelState>>({})
const pendingEdits = new Set<string>()

const pickerOpen = ref(false)
const editingPanel = ref<DashboardPanel>()
const dataPanels = computed(() => definition.value.panels.filter(panel => panel.kind !== 'rich_text'))
const hasData = computed(() => dataPanels.value.length > 0)
const viewDataPanel = ref<Panel>()
const viewDataState = computed(() => viewDataPanel.value && panelStates[viewDataPanel.value.id])
const viewDataResult = computed(() => viewDataState.value?.result)
const expandedPanel = ref<DashboardPanel>()
const draggingId = ref<string>()
const gridRef = ref<HTMLElement>()
const resizing = ref<{
  panelId: string
  axis: 'x' | 'y' | 'xy'
  startX: number
  startY: number
  startWidth: number
  startHeightPx: number
  gridWidth: number
}>()

const isDirty = computed(() =>
  JSON.stringify({ name: name.value, description: description.value, definition: definition.value }) !== savedSnapshot.value,
)

const displayTimeZone = computed(() => definition.value.time_zone || 'Tenant default')
const anyLoading = computed(() => Object.values(panelStates).some((s) => s.loading))
const defaultRangeOptions = TIME_RANGE_PRESETS.map((p) => ({ value: p.value, label: p.label }))
const timeZoneOptions = [
  { value: '', label: 'Tenant default' },
  ...COMMON_TIME_ZONES.map((tz) => ({ value: tz, label: tz })),
]

let autoTimer: ReturnType<typeof setInterval> | undefined
const MAX_IN_FLIGHT = 4
const requests = new Map<string, AbortController>()
const waiting: (() => void)[] = []
let available = MAX_IN_FLIGHT
let loadId = 0
const loadError = ref('')

function clearPanels() {
  pendingEdits.clear()
  pickerOpen.value = false
  editingPanel.value = undefined
  for (const controller of requests.values()) controller.abort()
  requests.clear()
  for (const id of Object.keys(panelStates)) delete panelStates[id]
  viewDataPanel.value = expandedPanel.value = undefined
}

function snapshot() {
  savedSnapshot.value = JSON.stringify({
    name: name.value,
    description: description.value,
    definition: definition.value,
  })
}

async function loadDashboard() {
  const id = ++loadId
  clearPanels()
  loadError.value = ''
  loading.value = true
  try {
    const res = await dashboardClient.getDashboard({ id: props.id })
    if (id !== loadId) return
    const d = res.dashboard
    if (!d) throw new Error('Dashboard not found')
    name.value = d.name
    description.value = d.description
    revision.value = d.revision
    const parsed: unknown = JSON.parse(d.definitionJson)
    if (!supportsDefinition(parsed)) {
      throw new Error('Unsupported dashboard version or panel type. Update the Admin UI to open this dashboard.')
    }
    definition.value = parsed
    snapshot()
    activeRange.value = rangeFromQuery(route.query, definition.value.default_range)
    const refQuery = Number(route.query.refresh ?? 0)
    refreshSeconds.value = REFRESH_OPTIONS.some((o) => o.value === refQuery) ? refQuery : 0
    editMode.value = route.query.edit === '1' && auth.editor
    void refreshAll()
  } catch (err) {
    if (id === loadId) loadError.value = errorMessage(err)
  } finally {
    if (id === loadId) loading.value = false
  }
}

function syncUrl(push = false) {
  const query = {
    ...route.query,
    ...rangeToQuery(activeRange.value),
    refresh: refreshSeconds.value > 0 ? String(refreshSeconds.value) : undefined,
    edit: editMode.value ? '1' : undefined,
  }
  if (push) void router.push({ query })
  else void router.replace({ query })
}

async function runPanel(panel: Panel, bypassCache: boolean, replace = false) {
  if (pendingEdits.has(panel.id)) return
  const previous = requests.get(panel.id)
  if (previous && !replace) return
  previous?.abort()
  const controller = new AbortController()
  const { signal } = controller
  requests.set(panel.id, controller)
  panelStates[panel.id] ??= { loading: false, page: 0 }
  const state = panelStates[panel.id]
  if (!state) return
  state.loading = true
  state.errorKind = undefined
  state.errorMessage = undefined
  // Share slots across manual refresh, polling, page changes and range navigation.
  if (available) available--
  else await new Promise<void>((resolve) => waiting.push(resolve))
  try {
    if (signal.aborted) return
    const res = await dashboardClient.queryPanel({
      dashboardId: props.id,
      panelId: panel.id,
      expectedRevision: editMode.value ? 0 : revision.value,
      rangeJson: JSON.stringify(activeRange.value),
      page: state.page,
      bypassCache,
    }, { signal })
    if (signal.aborted) return
    const outcome = res.outcome
    if (!outcome) {
      state.errorKind = 'unavailable'
      state.errorMessage = 'No response received.'
      return
    }
    if (outcome.status === PanelQueryStatus.READY) {
      state.result = JSON.parse(outcome.resultJson) as QueryResult
    } else if (outcome.status === PanelQueryStatus.PENDING && outcome.queryId) {
      await pollPanel(state, outcome.queryId, signal)
    } else {
      state.errorKind = outcome.errorKind
      state.errorMessage = outcome.errorMessage || 'Panel query failed.'
    }
  } catch (err) {
    if (signal.aborted) return
    state.errorKind = 'unavailable'
    state.errorMessage = errorMessage(err)
  } finally {
    if (!signal.aborted) {
      requests.delete(panel.id)
      if (state.errorMessage) state.result = undefined
      state.loading = false
    }
    const next = waiting.shift()
    if (next) next()
    else available++
  }
}

async function pollPanel(state: PanelState, queryId: string, signal: AbortSignal) {
  for (let i = 0; i < 40; i++) {
    await new Promise((r) => setTimeout(r, 500))
    if (signal.aborted) return
    const res = await dashboardClient.getDashboardQueryResult({ queryId }, { signal })
    if (signal.aborted) return
    const outcome = res.outcome
    if (outcome?.status === PanelQueryStatus.READY) {
      state.result = JSON.parse(outcome.resultJson) as QueryResult
      return
    }
    if (outcome?.status === PanelQueryStatus.FAILED) {
      state.errorKind = outcome.errorKind
      state.errorMessage = outcome.errorMessage || 'Database query failed.'
      return
    }
  }
  state.errorKind = 'timeout'
  state.errorMessage = 'Query took too long; please retry.'
}

async function refreshAll(reason: 'load' | 'manual' | 'range' | 'saved' = 'load') {
  if (reason === 'saved') pendingEdits.clear()
  const replace = reason === 'range' || reason === 'saved'
  const panels = dataPanels.value.filter((panel) => reason !== 'range' || panel.query.time_column)
  await Promise.all(panels.map((panel) => {
    const state = panelStates[panel.id]
    if (state && replace) state.page = 0
    return runPanel(panel, reason === 'manual', replace)
  }))
  if (!anyLoading.value) lastRefreshed.value = new Date()
}

watch(activeRange, (range) => {
  if (range.kind === 'custom') {
    customStart.value = range.start
    customEnd.value = range.end
  }
})

function setRange(range: TimeRange, navigate = true) {
  const current = activeRange.value
  if (current.kind === range.kind && (current.kind !== 'custom'
    || (range.kind === 'custom' && current.start === range.start && current.end === range.end))) return
  activeRange.value = range
  if (navigate) syncUrl(true)
  void refreshAll('range')
}

watch(() => route.query, (query) => {
  if (loading.value || loadError.value || route.params.id !== props.id) return
  const seconds = Number(query.refresh ?? 0)
  if (seconds !== refreshSeconds.value && REFRESH_OPTIONS.some((o) => o.value === seconds)) {
    refreshSeconds.value = seconds
  }
  setRange(rangeFromQuery(query, definition.value.default_range), false)
})

function setPreset(preset: string | undefined) {
  if (!preset) return
  if (preset === 'custom') {
    const now = new Date()
    const weekAgo = new Date(now.getTime() - 7 * 86_400_000)
    setRange({ kind: 'custom', start: weekAgo.toISOString(), end: now.toISOString() })
  } else {
    const choice = TIME_RANGE_PRESETS.find((p) => p.value === preset)
    if (choice) setRange({ kind: choice.value })
  }
}

function applyCustomRange() {
  const start = new Date(customStart.value)
  const end = new Date(customEnd.value)
  if (!(start < end)) {
    toast.error('Start must be before end.')
    return
  }
  setRange({ kind: 'custom', start: customStart.value, end: customEnd.value })
}

function setRefresh(seconds: string | undefined) {
  refreshSeconds.value = Number(seconds) || 0
  syncUrl()
}

watch([hasData, refreshSeconds], restartAutoRefresh)

function restartAutoRefresh() {
  if (autoTimer) {
    clearInterval(autoTimer)
    autoTimer = undefined
  }
  if (hasData.value && refreshSeconds.value > 0) {
    autoTimer = setInterval(() => {
      if (document.hidden || loading.value || loadError.value) return
      void refreshAll()
    }, refreshSeconds.value * 1000)
  }
}

function openEditPanel(panel: DashboardPanel) {
  pickerOpen.value = false
  editMode.value = true
  editingPanel.value = panel
}

function onPanelSaved(updated: DashboardPanel) {
  // A saved query's result can have a different shape from the edited panel.
  if (updated.kind !== 'rich_text') {
    pendingEdits.add(updated.id)
    requests.get(updated.id)?.abort()
    requests.delete(updated.id)
    delete panelStates[updated.id]
  }
  const idx = definition.value.panels.findIndex((p) => p.id === updated.id)
  if (idx >= 0) {
    definition.value.panels[idx] = updated
  } else {
    definition.value.panels.push(updated)
  }
  toast.info('Panel updated. Click Save to persist your dashboard.')
}

function duplicatePanel(panel: DashboardPanel) {
  const copy = panel.kind === 'rich_text' ? { ...panel } : clonePanel(panel)
  copy.id = crypto.randomUUID()
  if (copy.kind !== 'rich_text') pendingEdits.add(copy.id)
  copy.title = `${Array.from(panel.title).slice(0, 113).join('')} (copy)`
  const idx = definition.value.panels.findIndex((p) => p.id === panel.id)
  definition.value.panels.splice(idx + 1, 0, copy)
}

function removePanel(id: string) {
  requests.get(id)?.abort()
  requests.delete(id)
  delete panelStates[id]
  definition.value.panels = definition.value.panels.filter((p) => p.id !== id)
}

function movePanel(id: string, delta: number) {
  const list = [...definition.value.panels]
  const idx = list.findIndex((p) => p.id === id)
  const target = idx + delta
  if (idx < 0 || target < 0 || target >= list.length) return
  const [moved] = list.splice(idx, 1)
  list.splice(target, 0, moved!)
  definition.value.panels = list
}

function onDrop(targetId: string) {
  if (!draggingId.value || draggingId.value === targetId) return
  const list = [...definition.value.panels]
  const from = list.findIndex((p) => p.id === draggingId.value)
  const to = list.findIndex((p) => p.id === targetId)
  if (from < 0 || to < 0) return
  const [moved] = list.splice(from, 1)
  list.splice(to, 0, moved!)
  definition.value.panels = list
  draggingId.value = undefined
}

function setWidth(panel: DashboardPanel, width: PanelWidth) {
  panel.width = width
}

function setHeight(panel: DashboardPanel, height: PanelHeight) {
  panel.height = height
  delete panel.height_px
}

function startResize(event: PointerEvent, panel: DashboardPanel, axis: 'x' | 'y' | 'xy') {
  event.preventDefault()
  event.stopPropagation()
  const gridWidth = gridRef.value?.getBoundingClientRect().width || 1200
  resizing.value = {
    panelId: panel.id,
    axis,
    startX: event.clientX,
    startY: event.clientY,
    startWidth: panel.width,
    startHeightPx: panelBodyHeightPx(panel),
    gridWidth,
  }
  window.addEventListener('pointermove', onResizeMove)
  window.addEventListener('pointerup', stopResize)
}

function onResizeMove(event: PointerEvent) {
  const active = resizing.value
  if (!active) return
  const panel = definition.value.panels.find((p) => p.id === active.panelId)
  if (!panel) return
  if (active.axis === 'x' || active.axis === 'xy') {
    const colWidth = active.gridWidth / 12
    const deltaCols = (event.clientX - active.startX) / colWidth
    panel.width = snapPanelWidth(active.startWidth + deltaCols)
  }
  if (active.axis === 'y' || active.axis === 'xy') {
    const deltaY = event.clientY - active.startY
    panel.height_px = snapPanelHeightPx(active.startHeightPx + deltaY)
  }
}

function stopResize() {
  resizing.value = undefined
  window.removeEventListener('pointermove', onResizeMove)
  window.removeEventListener('pointerup', stopResize)
}

function definitionForSave() {
  const def = definition.value
  return { ...def, version: definitionVersion(def) }
}

async function saveDashboard() {
  saving.value = true
  try {
    const saved = definitionForSave()
    const res = await dashboardClient.saveDashboard({
      id: props.id,
      expectedRevision: revision.value,
      name: name.value,
      description: description.value,
      definitionJson: JSON.stringify(saved),
    })
    if (res.dashboard) {
      revision.value = res.dashboard.revision
      definition.value.version = saved.version
      snapshot()
      editMode.value = false
      syncUrl()
      toast.success('Dashboard saved')
      await refreshAll('saved')
    }
  } catch (err) {
    const message = errorMessage(err)
    if (message.includes('modified by someone else')) {
      conflictOpen.value = true
    } else {
      toast.error(message)
    }
  } finally {
    saving.value = false
  }
}

async function saveAsCopy() {
  saving.value = true
  try {
    const copy = definitionForSave()
    copy.panels = copy.panels.map(panel => ({ ...panel, id: crypto.randomUUID() }))
    const res = await dashboardClient.saveDashboard({
      name: `${Array.from(name.value).slice(0, 113).join('')} (copy)`,
      description: description.value,
      definitionJson: JSON.stringify(copy),
    })
    conflictOpen.value = false
    if (res.dashboard) {
      editMode.value = false
      await router.push({ name: 'dashboard', params: { id: res.dashboard.id } })
    }
  } catch (err) {
    toast.error(errorMessage(err))
  } finally {
    saving.value = false
  }
}

function cancelEdit() {
  if (savedSnapshot.value) {
    const restored = JSON.parse(savedSnapshot.value) as {
      name: string
      description: string
      definition: DashboardDefinition
    }
    name.value = restored.name
    description.value = restored.description
    definition.value = restored.definition
  }
  editMode.value = false
  syncUrl()
  void refreshAll('saved')
}

function openViewData(panel: Panel) {
  const state = panelStates[panel.id]
  if (!state?.result) return
  viewDataPanel.value = panel
}

function changeTablePage(panel: Panel, page: number) {
  const state = panelStates[panel.id]
  if (!state) return
  state.page = page
  void runPanel(panel, false, true)
}

function handleBeforeUnload(e: BeforeUnloadEvent) {
  if (editMode.value && isDirty.value) {
    e.preventDefault()
    e.returnValue = ''
  }
}

onBeforeRouteLeave(() => {
  if (!editMode.value || !isDirty.value) return true
  return window.confirm('You have unsaved dashboard changes. Leave without saving?')
})

onMounted(() => {
  window.addEventListener('beforeunload', handleBeforeUnload)
  void loadDashboard()
})

watch(() => props.id, () => {
  void loadDashboard()
})

onBeforeUnmount(() => {
  loadId++
  clearPanels()
  window.removeEventListener('beforeunload', handleBeforeUnload)
  stopResize()
  if (autoTimer) clearInterval(autoTimer)
})
</script>

<template>
  <div class="flex flex-col gap-4 p-4 md:p-6">
    <header
      v-if="!loadError"
      class="flex flex-col gap-3 border-b pb-3"
    >
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="min-w-0">
          <div class="flex items-center gap-2">
            <RouterLink
              to="/dashboards"
              class="text-sm text-muted-foreground hover:text-foreground"
            >
              Dashboards
            </RouterLink>
            <span class="text-muted-foreground">/</span>
            <h1 class="truncate text-xl font-semibold tracking-tight">
              {{ name || 'Dashboard' }}
            </h1>
            <span
              v-if="editMode && isDirty"
              class="inline-flex items-center gap-1 rounded-full bg-warning/15 px-2 py-0.5 text-[11px] font-medium text-warning"
            >
              Unsaved changes
            </span>
          </div>
          <p class="mt-0.5 flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground">
            <span v-if="description">{{ description }}</span>
            <span
              v-if="hasData"
              class="inline-flex items-center gap-1"
            >
              <Clock class="size-3" /> {{ displayTimeZone }}
            </span>
            <span class="tabular-nums">{{ definition.panels.length }} panel{{ definition.panels.length === 1 ? '' : 's' }}</span>
            <span
              v-if="hasData && lastRefreshed"
              class="tabular-nums"
            >Updated {{ lastRefreshed.toLocaleTimeString() }}</span>
          </p>
        </div>

        <div class="flex flex-wrap items-center gap-2">
          <template v-if="hasData">
            <SimpleSelect
              :model-value="activeRange.kind"
              class="w-40!"
              :options="[...TIME_RANGE_PRESETS, { value: 'custom', label: 'Custom range' }]"
              aria-label="Time range"
              @update:model-value="setPreset"
            />
            <template v-if="activeRange.kind === 'custom'">
              <span class="text-xs text-muted-foreground">UTC</span>
              <Input
                type="datetime-local"
                step="0.001"
                :model-value="pickerValue(customStart)"
                :title="customStart"
                aria-label="Range start (UTC)"
                class="h-8 w-64 text-xs"
                @update:model-value="updateEndpoint('start', $event)"
              />
              <Input
                type="datetime-local"
                step="0.001"
                :model-value="pickerValue(customEnd)"
                :title="customEnd"
                aria-label="Range end (UTC)"
                class="h-8 w-64 text-xs"
                @update:model-value="updateEndpoint('end', $event)"
              />
              <Button
                size="sm"
                variant="outline"
                @click="applyCustomRange"
              >
                Apply
              </Button>
            </template>
            <Button
              size="sm"
              variant="ghost"
              @click="setRange(definition.default_range)"
            >
              Reset range
            </Button>
            <SimpleSelect
              :model-value="String(refreshSeconds)"
              class="w-24!"
              :options="REFRESH_OPTIONS.map((o) => ({ value: String(o.value), label: o.label }))"
              aria-label="Auto-refresh"
              @update:model-value="setRefresh"
            />
            <Button
              size="sm"
              variant="outline"
              class="gap-1.5"
              @click="refreshAll('manual')"
            >
              <RefreshCw
                class="size-3.5"
                :class="anyLoading ? 'animate-spin' : ''"
              />
              Refresh
            </Button>
          </template>
          <template v-if="auth.editor && editMode">
            <Button
              size="sm"
              variant="outline"
              class="gap-1.5"
              @click="settingsOpen = true"
            >
              <Settings2 class="size-3.5" /> Settings
            </Button>
            <Button
              size="sm"
              variant="outline"
              class="gap-1.5"
              :disabled="definition.panels.length >= 24"
              @click="pickerOpen = true"
            >
              <Plus class="size-3.5" /> Add panel
            </Button>
            <Button
              size="sm"
              variant="outline"
              @click="cancelEdit"
            >
              Cancel
            </Button>
            <Button
              size="sm"
              class="gap-1.5"
              :disabled="saving"
              @click="saveDashboard"
            >
              <Save class="size-3.5" /> Save
            </Button>
          </template>
          <Button
            v-else-if="auth.editor"
            size="sm"
            variant="outline"
            class="gap-1.5"
            @click="editMode = true; syncUrl()"
          >
            <Pencil class="size-3.5" /> Edit
          </Button>
          <RouterLink :to="{ name: 'guide', params: { topic: ['dashboards'] } }">
            <Button
              size="icon"
              variant="ghost"
              class="size-8"
              aria-label="Help"
            >
              <HelpCircle class="size-4" />
            </Button>
          </RouterLink>
        </div>
      </div>
    </header>

    <div
      v-if="loading"
      class="flex items-center justify-center gap-2 rounded-lg border p-14 text-sm text-muted-foreground"
    >
      <Loader2 class="size-4 animate-spin" /> Loading dashboard…
    </div>

    <p
      v-else-if="loadError"
      role="alert"
    >
      {{ loadError }}
    </p>
    <div
      v-else-if="!definition.panels.length"
      class="rounded-xl border border-dashed bg-muted/15 px-6 py-12 text-center"
    >
      <h2 class="text-base font-semibold">
        Start building this dashboard
      </h2>
      <p class="mx-auto mt-1 max-w-md text-sm text-muted-foreground">
        {{ auth.editor ? 'Start with text or choose a chart or table to show data.' : 'An editor can add panels to this dashboard.' }}
      </p>
      <DashboardPanelPicker
        v-if="auth.editor"
        class="mx-auto mt-6 max-w-4xl"
        @select="openEditPanel"
      />
    </div>

    <div
      v-else
      ref="gridRef"
      class="grid grid-cols-12 gap-4"
    >
      <article
        v-for="(panel, idx) in definition.panels"
        :key="panel.id"
        class="relative flex min-w-0 flex-col rounded-xl border bg-card"
        :class="[
          widthSpanClass(panel.width),
          editMode ? 'border-dashed ring-1 ring-border/40' : '',
          resizing?.panelId === panel.id ? 'select-none ring-2 ring-primary/60' : '',
        ]"
        :draggable="editMode && !resizing"
        @dragstart="draggingId = panel.id"
        @dragover.prevent
        @drop="onDrop(panel.id)"
      >
        <div class="flex flex-col gap-2 border-b px-3.5 py-2.5">
          <div class="flex items-start justify-between gap-2">
            <div class="flex min-w-0 items-start gap-1.5">
              <GripVertical
                v-if="editMode"
                class="mt-0.5 size-4 shrink-0 cursor-grab text-muted-foreground"
              />
              <div class="min-w-0">
                <h2 class="truncate text-sm font-semibold">
                  {{ panel.title }}
                </h2>
                <p
                  v-if="panel.description"
                  class="truncate text-xs text-muted-foreground"
                >
                  {{ panel.description }}
                </p>
              </div>
            </div>

            <div class="flex shrink-0 items-center gap-1">
              <span
                v-if="panelStates[panel.id]?.result?.not_filtered_by_time"
                class="hidden rounded-full border px-2 py-0.5 text-[10px] text-muted-foreground sm:inline-block"
              >
                Not filtered by time
              </span>
              <span
                v-if="panelStates[panel.id]?.loading && panelStates[panel.id]?.result"
                class="inline-flex items-center gap-1 text-[10px] text-muted-foreground"
              >
                <Loader2 class="size-3 animate-spin" /> Updating
              </span>
              <template v-if="editMode">
                <Button
                  size="icon"
                  variant="ghost"
                  class="size-7"
                  :disabled="idx === 0"
                  aria-label="Move panel earlier"
                  @click="movePanel(panel.id, -1)"
                >
                  <ArrowLeft class="size-3.5" />
                </Button>
                <Button
                  size="icon"
                  variant="ghost"
                  class="size-7"
                  :disabled="idx === definition.panels.length - 1"
                  aria-label="Move panel later"
                  @click="movePanel(panel.id, 1)"
                >
                  <ArrowRight class="size-3.5" />
                </Button>
                <Button
                  size="icon"
                  variant="ghost"
                  class="size-7"
                  title="Edit panel"
                  aria-label="Edit panel"
                  @click="openEditPanel(panel)"
                >
                  <Pencil class="size-3.5" />
                </Button>
                <Button
                  size="icon"
                  variant="ghost"
                  class="size-7"
                  title="Duplicate panel"
                  aria-label="Duplicate panel"
                  :disabled="definition.panels.length >= 24"
                  @click="duplicatePanel(panel)"
                >
                  <Copy class="size-3.5" />
                </Button>
                <Button
                  size="icon"
                  variant="ghost"
                  class="size-7 text-destructive"
                  title="Remove panel"
                  aria-label="Remove panel"
                  @click="removePanel(panel.id)"
                >
                  <Trash2 class="size-3.5" />
                </Button>
              </template>
              <template v-else-if="panel.kind === 'rich_text' || panelStates[panel.id]?.result">
                <Button
                  v-if="panel.kind !== 'rich_text'"
                  size="icon"
                  variant="ghost"
                  class="size-7"
                  title="View data"
                  aria-label="View data"
                  @click="openViewData(panel)"
                >
                  <Table2 class="size-3.5" />
                </Button>
                <Button
                  size="icon"
                  variant="ghost"
                  class="size-7"
                  title="Expand panel"
                  aria-label="Expand panel"
                  @click="expandedPanel = panel"
                >
                  <Maximize2 class="size-3.5" />
                </Button>
              </template>
            </div>
          </div>

          <p
            v-if="editMode && panel.kind !== 'rich_text' && panel.query.dimensions.some((d) => d.expression)"
            class="truncate font-mono text-[11px] text-muted-foreground"
            :title="panel.query.dimensions.map((d) => d.expression).filter(Boolean).join('\n')"
          >
            Grouped by {{ panel.query.dimensions.map((d) => d.expression).filter(Boolean).join(', ') }}
          </p>

          <div
            v-if="editMode"
            class="flex flex-wrap items-center justify-between gap-2 text-[11px]"
          >
            <div class="flex items-center gap-1.5">
              <span class="text-muted-foreground">Width</span>
              <div class="inline-flex overflow-hidden rounded border">
                <button
                  v-for="w in WIDTH_OPTIONS"
                  :key="w"
                  type="button"
                  class="border-l px-2 py-0.5 tabular-nums transition-colors first:border-0"
                  :class="panel.width === w ? 'bg-primary text-primary-foreground' : 'text-muted-foreground hover:bg-accent'"
                  @click="setWidth(panel, w)"
                >
                  {{ w }}
                </button>
              </div>
            </div>
            <div class="flex items-center gap-1.5">
              <span class="text-muted-foreground">Height</span>
              <div class="inline-flex overflow-hidden rounded border">
                <button
                  v-for="h in HEIGHT_OPTIONS"
                  :key="h.value"
                  type="button"
                  class="border-l px-2 py-0.5 transition-colors first:border-0"
                  :class="!panel.height_px && panel.height === h.value ? 'bg-primary text-primary-foreground' : 'text-muted-foreground hover:bg-accent'"
                  :title="`${h.label} (${h.px}px)`"
                  @click="setHeight(panel, h.value)"
                >
                  {{ h.label[0] }}
                </button>
              </div>
              <span
                class="tabular-nums text-muted-foreground"
                title="Drag the bottom or corner edge to resize"
              >{{ panelBodyHeightPx(panel) }}px</span>
            </div>
          </div>
        </div>

        <div
          class="relative w-full shrink-0 overflow-hidden p-2"
          :style="{ height: `${panelBodyHeightPx(panel)}px` }"
        >
          <RichTextBody
            v-if="panel.kind === 'rich_text'"
            :text="panel.text"
            :aria-label="panel.title"
            role="region"
            tabindex="0"
            class="h-full overflow-auto px-1.5 py-1 text-sm leading-relaxed select-text"
          />
          <div
            v-else-if="editMode && !panelStates[panel.id]"
            class="flex h-full items-center justify-center text-sm text-muted-foreground"
          >
            Save the dashboard to load this panel.
          </div>
          <div
            v-else-if="panelStates[panel.id]?.errorMessage && !panelStates[panel.id]?.loading"
            class="flex h-full flex-col items-center justify-center gap-2 px-6 text-center"
          >
            <AlertTriangle class="size-5 text-destructive" />
            <p class="text-sm font-medium">
              {{ errorSummary(panelStates[panel.id]?.errorKind).title }}
            </p>
            <p class="max-w-xs text-xs text-muted-foreground">
              {{ panelStates[panel.id]?.errorMessage || errorSummary(panelStates[panel.id]?.errorKind).hint }}
            </p>
            <Button
              v-if="panelStates[panel.id]?.errorKind !== 'missing_permission'"
              size="sm"
              variant="outline"
              @click="runPanel(panel, true)"
            >
              Retry
            </Button>
          </div>
          <div
            v-else-if="panelStates[panel.id]?.loading && !panelStates[panel.id]?.result"
            class="flex h-full items-center justify-center gap-2 text-sm text-muted-foreground"
          >
            <Loader2 class="size-4 animate-spin" /> Loading…
          </div>
          <div
            v-else-if="!panelStates[panel.id]?.result?.rows?.length"
            class="flex h-full items-center justify-center text-sm text-muted-foreground"
          >
            No data for this time range.
          </div>
          <DashboardTable
            v-else-if="panel.chart.kind === 'table'"
            :panel="panel"
            :result="panelStates[panel.id]!.result!"
            :page="panelStates[panel.id]?.page ?? 0"
            :busy="panelStates[panel.id]?.loading"
            @update:page="changeTablePage(panel, $event)"
          />
          <DashboardChart
            v-else
            :panel="panel"
            :result="panelStates[panel.id]!.result!"
            :allow-zoom="!editMode && !panelStates[panel.id]?.loading"
            @zoom="setRange"
          />
        </div>

        <p
          v-if="panelStates[panel.id]?.result?.notice"
          class="border-t px-3.5 py-1.5 text-xs text-muted-foreground"
        >
          {{ panelStates[panel.id]?.result?.notice }}
        </p>

        <!-- Direct drag-to-resize handles in edit mode -->
        <template v-if="editMode">
          <div
            class="absolute inset-y-2 right-0 z-10 w-2 cursor-ew-resize rounded-r transition-colors hover:bg-primary/30"
            title="Drag to resize width"
            aria-label="Resize panel width"
            @pointerdown="startResize($event, panel, 'x')"
          />
          <div
            class="absolute inset-x-2 bottom-0 z-10 h-2 cursor-ns-resize rounded-b transition-colors hover:bg-primary/30"
            title="Drag to resize height"
            aria-label="Resize panel height"
            @pointerdown="startResize($event, panel, 'y')"
          />
          <div
            class="absolute right-0 bottom-0 z-20 flex size-4 cursor-nwse-resize items-end justify-end rounded-br-xl p-0.5 text-muted-foreground hover:text-primary-text"
            title="Drag to resize width and height"
            aria-label="Resize panel"
            @pointerdown="startResize($event, panel, 'xy')"
          >
            <svg
              viewBox="0 0 10 10"
              class="size-2.5"
              fill="none"
              stroke="currentColor"
              stroke-width="1.5"
            >
              <path d="M9 3L3 9M9 6.5L6.5 9" />
            </svg>
          </div>
          <span
            v-if="resizing?.panelId === panel.id"
            class="pointer-events-none absolute right-3 bottom-3 z-30 rounded bg-popover px-2 py-0.5 text-[11px] font-medium text-popover-foreground shadow border tabular-nums"
          >
            {{ panel.width }}/12 × {{ panelBodyHeightPx(panel) }}px
          </span>
        </template>
      </article>
    </div>

    <Dialog v-model:open="pickerOpen">
      <DialogContent class="max-h-[90dvh] overflow-auto sm:max-w-4xl">
        <DialogHeader>
          <DialogTitle>Add panel</DialogTitle>
          <DialogDescription>Choose what to show on your dashboard.</DialogDescription>
        </DialogHeader>
        <DashboardPanelPicker @select="openEditPanel" />
      </DialogContent>
    </Dialog>
    <DashboardTextEditor
      v-if="editingPanel?.kind === 'rich_text'"
      :panel="editingPanel"
      @save="onPanelSaved"
      @close="editingPanel = undefined"
    />
    <DashboardPanelEditor
      v-else-if="editingPanel"
      open
      :panel="editingPanel"
      :range="activeRange"
      :dashboard-time-zone="definition.time_zone"
      @update:open="!$event && (editingPanel = undefined)"
      @save="onPanelSaved"
    />

    <!-- Expanded full-size panel modal -->
    <Dialog
      :open="!!expandedPanel"
      @update:open="!$event && (expandedPanel = undefined)"
    >
      <DialogContent class="flex h-[88dvh] w-[calc(100vw-2rem)] max-w-none flex-col gap-0 overflow-hidden p-0 sm:max-w-[min(96vw,80rem)]">
        <DialogHeader class="shrink-0 border-b px-6 py-4 pr-12">
          <DialogTitle>{{ expandedPanel?.title }}</DialogTitle>
          <DialogDescription>
            {{ expandedPanel && panelStates[expandedPanel.id]?.loading ? 'Updating…' : expandedPanel?.description || 'Expanded view for detailed inspection.' }}
          </DialogDescription>
        </DialogHeader>
        <RichTextBody
          v-if="expandedPanel?.kind === 'rich_text'"
          :text="expandedPanel.text"
          tabindex="0"
          class="min-h-0 flex-1 overflow-auto p-6 leading-relaxed select-text"
        />
        <div
          v-else-if="expandedPanel && panelStates[expandedPanel.id]?.result"
          class="min-h-0 flex-1 overflow-hidden p-4"
        >
          <DashboardTable
            v-if="expandedPanel.chart.kind === 'table'"
            :panel="expandedPanel"
            :result="panelStates[expandedPanel.id]!.result!"
            show-export
            :page="panelStates[expandedPanel.id]?.page"
            :busy="panelStates[expandedPanel.id]?.loading"
            @update:page="changeTablePage(expandedPanel, $event)"
          />
          <DashboardChart
            v-else
            :panel="expandedPanel"
            :result="panelStates[expandedPanel.id]!.result!"
            :allow-zoom="!editMode && !panelStates[expandedPanel.id]?.loading"
            @zoom="setRange($event); expandedPanel = undefined"
          />
        </div>
        <p
          v-else-if="expandedPanel"
          class="p-4"
        >
          {{ panelStates[expandedPanel.id]?.errorMessage }}
        </p>
      </DialogContent>
    </Dialog>

    <!-- View data and export the current result -->
    <Dialog
      :open="!!viewDataPanel"
      @update:open="!$event && (viewDataPanel = undefined)"
    >
      <DialogContent class="max-h-[85vh] w-[calc(100vw-2rem)] max-w-none sm:max-w-4xl">
        <DialogHeader>
          <DialogTitle>{{ viewDataPanel?.title }}</DialogTitle>
          <DialogDescription>
            {{ viewDataState?.loading ? 'Updating…' : 'Exact values displayed in this panel.' }}
          </DialogDescription>
        </DialogHeader>
        <div
          v-if="viewDataPanel && viewDataResult"
          class="max-h-[60vh] overflow-auto rounded border"
        >
          <DashboardTable
            :panel="viewDataPanel"
            :result="viewDataResult"
            show-export
            :page="viewDataState?.page"
            :busy="viewDataState?.loading"
            @update:page="changeTablePage(viewDataPanel, $event)"
          />
        </div>
        <p v-else-if="viewDataState?.errorMessage">
          {{ viewDataState.errorMessage }}
        </p>
      </DialogContent>
    </Dialog>

    <!-- Dashboard settings modal -->
    <Dialog v-model:open="settingsOpen">
      <DialogContent class="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>Dashboard settings</DialogTitle>
          <DialogDescription>
            Update the name, description, default time range, and time zone.
          </DialogDescription>
        </DialogHeader>
        <div class="space-y-3 py-2">
          <div class="space-y-1">
            <Label>Name</Label>
            <Input v-model="name" />
          </div>
          <div class="space-y-1">
            <Label>Description</Label>
            <Textarea
              v-model="description"
              rows="2"
            />
          </div>
          <div class="space-y-1">
            <Label>Default time range</Label>
            <SimpleSelect
              :model-value="definition.default_range.kind === 'custom' ? 'last_7d' : definition.default_range.kind"
              :options="defaultRangeOptions"
              @update:model-value="definition.default_range = { kind: ($event || 'last_7d') as TimeRangePreset }"
            />
          </div>
          <div class="space-y-1">
            <Label>Time zone</Label>
            <SimpleSelect
              :model-value="definition.time_zone ?? ''"
              :options="timeZoneOptions"
              @update:model-value="definition.time_zone = $event || undefined"
            />
          </div>
        </div>
        <DialogFooter>
          <Button @click="settingsOpen = false">
            Done
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <Dialog v-model:open="conflictOpen">
      <DialogContent class="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>Dashboard changed</DialogTitle>
          <DialogDescription>
            Someone else saved a newer revision. Your edits are still here. Reload their version or save yours as a copy.
          </DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <Button
            variant="outline"
            @click="conflictOpen = false; loadDashboard()"
          >
            Reload latest
          </Button>
          <Button
            :disabled="saving"
            @click="saveAsCopy"
          >
            Save as copy
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  </div>
</template>
