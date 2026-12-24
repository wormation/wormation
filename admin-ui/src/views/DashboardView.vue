<script setup lang="ts">
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  BarChart3,
  Clock,
  Copy,
  GripVertical,
  HelpCircle,
  LineChart,
  Loader2,
  Maximize2,
  Pencil,
  PieChart,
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
import DashboardChart from '@/components/dashboards/DashboardChart.vue'
import DashboardPanelEditor from '@/components/dashboards/DashboardPanelEditor.vue'
import DashboardTable from '@/components/dashboards/DashboardTable.vue'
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
  newPanel,
  panelBodyHeightPx,
  panelStarter,
  rangeFromQuery,
  rangeToQuery,
  REFRESH_OPTIONS,
  snapPanelHeightPx,
  snapPanelWidth,
  TIME_RANGE_PRESETS,
  WIDTH_OPTIONS,
  widthSpanClass,
  type DashboardDefinition,
  type Panel,
  type PanelHeight,
  type PanelWidth,
  type QueryResult,
  type TimeRange,
  type TimeRangePreset,
} from '@/lib/dashboards'
import { useAuthStore } from '@/stores/auth'

const props = defineProps<{ id: string }>()

const route = useRoute()
const router = useRouter()
const auth = useAuthStore()

const STARTERS = [
  { kind: 'bar', title: 'Bar chart', description: 'Compare categories or time buckets', icon: BarChart3 },
  { kind: 'line', title: 'Time series', description: 'Track metrics across time', icon: LineChart },
  { kind: 'pie', title: 'Pie / donut', description: 'Show share of a single total', icon: PieChart },
  { kind: 'table', title: 'Data table', description: 'Display rows or grouped summaries', icon: Table2 },
] as const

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
const refreshSeconds = ref<number>(0)

interface PanelState {
  loading: boolean
  result?: QueryResult
  errorKind?: string
  errorMessage?: string
  page: number
}
const panelStates = reactive<Record<string, PanelState>>({})

const editorOpen = ref(false)
const editingPanel = ref<Panel>()
const viewDataPanel = ref<Panel>()
const viewDataResult = ref<QueryResult>()
const expandedPanel = ref<Panel>()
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

function snapshot() {
  savedSnapshot.value = JSON.stringify({
    name: name.value,
    description: description.value,
    definition: definition.value,
  })
}

async function loadDashboard() {
  loading.value = true
  try {
    const res = await dashboardClient.getDashboard({ id: props.id })
    const d = res.dashboard
    if (!d) throw new Error('Dashboard not found')
    name.value = d.name
    description.value = d.description
    revision.value = d.revision
    definition.value = JSON.parse(d.definitionJson) as DashboardDefinition
    snapshot()
    activeRange.value = rangeFromQuery(route.query, definition.value.default_range)
    const refQuery = Number(route.query.refresh ?? 0)
    if (REFRESH_OPTIONS.some((o) => o.value === refQuery)) refreshSeconds.value = refQuery
    if (activeRange.value.kind === 'custom') {
      customStart.value = activeRange.value.start.slice(0, 16)
      customEnd.value = activeRange.value.end.slice(0, 16)
    }
    if (route.query.edit === '1' && auth.editor) editMode.value = true
    await refreshAll(false)
  } catch (err) {
    toast.error(errorMessage(err))
  } finally {
    loading.value = false
  }
}

function syncUrl() {
  const query = {
    ...route.query,
    ...rangeToQuery(activeRange.value),
    refresh: refreshSeconds.value > 0 ? String(refreshSeconds.value) : undefined,
    edit: editMode.value ? '1' : undefined,
  }
  void router.replace({ query })
}

async function runPanel(panel: Panel, bypassCache: boolean) {
  const state = panelStates[panel.id] ?? (panelStates[panel.id] = { loading: false, page: 0 })
  if (state.loading) return
  state.loading = true
  state.errorKind = undefined
  state.errorMessage = undefined
  try {
    const res = await dashboardClient.queryPanel({
      dashboardId: props.id,
      panelId: panel.id,
      expectedRevision: editMode.value ? 0 : revision.value,
      rangeJson: JSON.stringify(activeRange.value),
      page: state.page,
      bypassCache,
    })
    const outcome = res.outcome
    if (!outcome) {
      state.errorKind = 'unavailable'
      state.errorMessage = 'No response received.'
      return
    }
    if (outcome.status === PanelQueryStatus.READY) {
      state.result = JSON.parse(outcome.resultJson) as QueryResult
    } else if (outcome.status === PanelQueryStatus.PENDING && outcome.queryId) {
      await pollPanel(panel.id, outcome.queryId)
    } else {
      state.errorKind = outcome.errorKind
      state.errorMessage = outcome.errorMessage || 'Panel query failed.'
    }
  } catch (err) {
    state.errorKind = 'unavailable'
    state.errorMessage = errorMessage(err)
  } finally {
    state.loading = false
  }
}

async function pollPanel(panelId: string, queryId: string) {
  const state = panelStates[panelId]
  if (!state) return
  for (let i = 0; i < 40; i++) {
    await new Promise((r) => setTimeout(r, 500))
    const res = await dashboardClient.getDashboardQueryResult({ queryId })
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

async function refreshAll(bypassCache: boolean) {
  const queue = [...definition.value.panels]
  const workers = Array.from({ length: Math.min(MAX_IN_FLIGHT, queue.length) }, async () => {
    while (queue.length) {
      const next = queue.shift()
      if (next) await runPanel(next, bypassCache)
    }
  })
  await Promise.all(workers)
  lastRefreshed.value = new Date()
}

function setPreset(preset: string | undefined) {
  if (!preset) return
  if (preset === 'custom') {
    const now = new Date()
    const weekAgo = new Date(now.getTime() - 7 * 86_400_000)
    customStart.value = weekAgo.toISOString().slice(0, 16)
    customEnd.value = now.toISOString().slice(0, 16)
    activeRange.value = { kind: 'custom', start: weekAgo.toISOString(), end: now.toISOString() }
  } else {
    activeRange.value = { kind: preset as Exclude<TimeRange['kind'], 'custom'> }
  }
  syncUrl()
  void refreshAll(false)
}

function applyCustomRange() {
  const start = new Date(customStart.value)
  const end = new Date(customEnd.value)
  if (Number.isNaN(start.getTime()) || Number.isNaN(end.getTime()) || start >= end) {
    toast.error('Start must be before end.')
    return
  }
  activeRange.value = { kind: 'custom', start: start.toISOString(), end: end.toISOString() }
  syncUrl()
  void refreshAll(false)
}

function setRefresh(seconds: string | undefined) {
  refreshSeconds.value = Number(seconds) || 0
  syncUrl()
  restartAutoRefresh()
}

function restartAutoRefresh() {
  if (autoTimer) {
    clearInterval(autoTimer)
    autoTimer = undefined
  }
  if (refreshSeconds.value > 0) {
    autoTimer = setInterval(() => {
      if (document.hidden) return
      void refreshAll(false)
    }, refreshSeconds.value * 1000)
  }
}

function addPanel() {
  editingPanel.value = newPanel()
  editorOpen.value = true
}

function startWith(kind: 'bar' | 'line' | 'pie' | 'table') {
  editMode.value = true
  editingPanel.value = panelStarter(kind)
  editorOpen.value = true
}

function openEditPanel(panel: Panel) {
  editingPanel.value = clonePanel(panel)
  editorOpen.value = true
}

function onPanelSaved(updated: Panel) {
  const idx = definition.value.panels.findIndex((p) => p.id === updated.id)
  if (idx >= 0) {
    definition.value.panels[idx] = updated
  } else {
    definition.value.panels.push(updated)
  }
  toast.info('Panel updated. Click Save to persist your dashboard.')
}

function duplicatePanel(panel: Panel) {
  const copy = clonePanel(panel)
  copy.id = crypto.randomUUID()
  copy.title = `${panel.title} (copy)`
  const idx = definition.value.panels.findIndex((p) => p.id === panel.id)
  definition.value.panels.splice(idx + 1, 0, copy)
}

function removePanel(id: string) {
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

function setWidth(panel: Panel, width: PanelWidth) {
  panel.width = width
}

function setHeight(panel: Panel, height: PanelHeight) {
  panel.height = height
  delete panel.height_px
}

function startResize(event: PointerEvent, panel: Panel, axis: 'x' | 'y' | 'xy') {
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

async function saveDashboard() {
  saving.value = true
  try {
    const res = await dashboardClient.saveDashboard({
      id: props.id,
      expectedRevision: revision.value,
      name: name.value,
      description: description.value,
      definitionJson: JSON.stringify(definition.value),
    })
    if (res.dashboard) {
      revision.value = res.dashboard.revision
      snapshot()
      editMode.value = false
      syncUrl()
      toast.success('Dashboard saved')
      await refreshAll(false)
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
    const res = await dashboardClient.saveDashboard({
      name: `${name.value} (copy)`,
      description: description.value,
      definitionJson: JSON.stringify(definition.value),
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
}

function openViewData(panel: Panel) {
  const state = panelStates[panel.id]
  if (!state?.result) return
  viewDataPanel.value = panel
  viewDataResult.value = state.result
}

function changeTablePage(panel: Panel, page: number) {
  const state = panelStates[panel.id]
  if (!state) return
  state.page = page
  void runPanel(panel, false)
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
  restartAutoRefresh()
})

watch(() => props.id, () => {
  void loadDashboard()
})

onBeforeUnmount(() => {
  window.removeEventListener('beforeunload', handleBeforeUnload)
  stopResize()
  if (autoTimer) clearInterval(autoTimer)
})
</script>

<template>
  <div class="flex flex-col gap-4 p-4 md:p-6">
    <header class="flex flex-col gap-3 border-b pb-3">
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
            <span class="inline-flex items-center gap-1">
              <Clock class="size-3" /> {{ displayTimeZone }}
            </span>
            <span class="tabular-nums">{{ definition.panels.length }} panel{{ definition.panels.length === 1 ? '' : 's' }}</span>
            <span
              v-if="lastRefreshed"
              class="tabular-nums"
            >Updated {{ lastRefreshed.toLocaleTimeString() }}</span>
          </p>
        </div>

        <div class="flex flex-wrap items-center gap-2">
          <SimpleSelect
            :model-value="activeRange.kind"
            class="w-40"
            :options="[...TIME_RANGE_PRESETS, { value: 'custom', label: 'Custom range' }]"
            aria-label="Time range"
            @update:model-value="setPreset"
          />
          <template v-if="activeRange.kind === 'custom'">
            <Input
              v-model="customStart"
              type="datetime-local"
              class="h-8 w-44 text-xs"
            />
            <Input
              v-model="customEnd"
              type="datetime-local"
              class="h-8 w-44 text-xs"
            />
            <Button
              size="sm"
              variant="outline"
              @click="applyCustomRange"
            >
              Apply
            </Button>
          </template>
          <SimpleSelect
            :model-value="String(refreshSeconds)"
            class="w-24"
            :options="REFRESH_OPTIONS.map((o) => ({ value: String(o.value), label: o.label }))"
            aria-label="Auto-refresh"
            @update:model-value="setRefresh"
          />
          <Button
            size="sm"
            variant="outline"
            class="gap-1.5"
            @click="refreshAll(true)"
          >
            <RefreshCw
              class="size-3.5"
              :class="anyLoading ? 'animate-spin' : ''"
            />
            Refresh
          </Button>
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
              @click="addPanel"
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

    <div
      v-else-if="!definition.panels.length"
      class="rounded-xl border border-dashed bg-muted/15 px-6 py-12 text-center"
    >
      <h2 class="text-base font-semibold">
        Start building this dashboard
      </h2>
      <p class="mx-auto mt-1 max-w-md text-sm text-muted-foreground">
        {{ auth.editor ? 'Pick a chart type to add your first panel from an Internal Table or connected database.' : 'An editor can add panels to this dashboard.' }}
      </p>
      <div
        v-if="auth.editor"
        class="mx-auto mt-6 grid max-w-2xl grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4"
      >
        <button
          v-for="starter in STARTERS"
          :key="starter.kind"
          type="button"
          class="flex flex-col items-center gap-2 rounded-lg border bg-card p-4 text-center transition-colors hover:border-primary hover:bg-primary/5"
          @click="startWith(starter.kind)"
        >
          <component
            :is="starter.icon"
            class="size-6 text-primary-text"
          />
          <span class="text-sm font-medium">{{ starter.title }}</span>
          <span class="text-xs text-muted-foreground">{{ starter.description }}</span>
        </button>
      </div>
    </div>

    <div
      v-else
      ref="gridRef"
      class="grid grid-cols-12 gap-4"
    >
      <article
        v-for="(panel, idx) in definition.panels"
        :key="panel.id"
        class="relative flex flex-col rounded-xl border bg-card"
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
                <Loader2 class="size-3 animate-spin" />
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
              <template v-else-if="panelStates[panel.id]?.result">
                <Button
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
          <div
            v-if="panelStates[panel.id]?.errorMessage && !panelStates[panel.id]?.loading"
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
            @update:page="changeTablePage(panel, $event)"
          />
          <DashboardChart
            v-else
            :panel="panel"
            :result="panelStates[panel.id]!.result!"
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

    <DashboardPanelEditor
      v-if="editingPanel"
      v-model:open="editorOpen"
      :panel="editingPanel"
      :range="activeRange"
      :dashboard-time-zone="definition.time_zone"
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
            {{ expandedPanel?.description || 'Expanded view for detailed inspection.' }}
          </DialogDescription>
        </DialogHeader>
        <div
          v-if="expandedPanel && panelStates[expandedPanel.id]?.result"
          class="min-h-0 flex-1 overflow-hidden p-4"
        >
          <DashboardTable
            v-if="expandedPanel.chart.kind === 'table'"
            :panel="expandedPanel"
            :result="panelStates[expandedPanel.id]!.result!"
            show-export
          />
          <DashboardChart
            v-else
            :panel="expandedPanel"
            :result="panelStates[expandedPanel.id]!.result!"
          />
        </div>
      </DialogContent>
    </Dialog>

    <!-- View data exact table + CSV export -->
    <Dialog
      :open="!!viewDataPanel"
      @update:open="!$event && (viewDataPanel = undefined)"
    >
      <DialogContent class="max-h-[85vh] w-[calc(100vw-2rem)] max-w-none sm:max-w-4xl">
        <DialogHeader>
          <DialogTitle>{{ viewDataPanel?.title }}</DialogTitle>
          <DialogDescription>
            Exact values displayed in this panel.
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
          />
        </div>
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
