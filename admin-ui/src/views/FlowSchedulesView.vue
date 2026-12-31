<script setup lang="ts">
import { ChevronLeft, ChevronRight, Eye, RefreshCw } from '@lucide/vue'
import { refDebounced, useDocumentVisibility, useIntervalFn } from '@vueuse/core'
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { errorMessage, flowClient } from '@/api/client'
import SegmentedControl from '@/components/SegmentedControl.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import TimezoneSelect from '@/components/TimezoneSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import FlowOverview from '@/flow/FlowOverview.vue'
import ScheduleCalendar from '@/flow/ScheduleCalendar.vue'
import ScheduleDetail from '@/flow/ScheduleDetail.vue'
import ScheduleRuns from '@/flow/ScheduleRuns.vue'
import { activity } from '@/flow/scheduleCalendar'
import { statuses } from './executionStats'
import ScheduleTimeline from '@/flow/ScheduleTimeline.vue'
import { clock, countLabel, entries, hour, outcomeLabel, period, recorded, scales, states, zooms, type Scale, type Selection } from '@/flow/schedules'
import type { ListSchedulesResponse, PublishedSchedule } from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const visibility = useDocumentVisibility()
const selection = shallowRef<Selection>()
const page = shallowRef<ListSchedulesResponse>()
const error = ref('')
const loading = ref(false)
const now = ref(Date.now())
const revision = ref(0)
const agenda = ref(false)
const modes = [{ value: 'timeline', label: 'Timeline' }, { value: 'calendar', label: 'Calendar' }]
const activities = [{ value: 'all', label: 'All' }, { value: 'executed', label: 'Executed' }, { value: 'upcoming', label: 'Upcoming' }]
const options = [{ value: '', label: 'All outcomes' }, ...statuses]
const legacy = computed(() => auth.operator && query('view') === 'history')
const outcome = computed(() => auth.operator ? statuses.find(s => s.value === query('outcome'))?.value ?? '' : '')
const show = computed(() => {
  if (!auth.operator) return 'upcoming'
  if (outcome.value || legacy.value) return 'executed'
  return activities.find(a => a.value === query('show'))?.value ?? 'all'
})
const history = computed(() => show.value !== 'upcoming')
const includesRuns = computed(() => history.value && !!page.value?.historyAvailable)
const serverNow = computed(() => Date.parse(page.value?.serverTime ?? '') || now.value)
const runSelection = computed(() => {
  const selected = selection.value
  return selected?.bucket && recorded(selected.bucket) ? { row: selected.row, bucket: selected.bucket } : undefined
})

function query(key: string) {
  const value = route.query[key]
  return typeof value === 'string' ? value : ''
}
function change(values: Record<string, string | undefined>, replace = false) {
  const normalized = legacy.value ? {
    view: 'timeline', show: 'executed', hours: zoom.value, q: search.value || undefined,
    at: query('end') ? iso(window.value.from) : undefined, anchor: 'exact', find: undefined, end: undefined, range: undefined,
  } : {}
  const state = filter.value === 'all' ? 'all' : query('state') || undefined
  const location = { query: { ...route.query, state, ...normalized, ...values } }
  void (replace ? router.replace(location) : router.push(location))
}
const filter = computed(() => {
  // Old History links and unfiltered page cursors included inactive triggers.
  if (!query('state') && (legacy.value || query('after'))) return 'all'
  return states.find(s => s.value === query('state'))?.value ?? 'active'
})
const search = computed(() => legacy.value ? query('find') : query('q'))
const text = ref(search.value)
watch(search, value => { text.value = value })
watch(refDebounced(text, 250), value => {
  if (route.name === 'flow-schedules' && value === text.value && value.trim() !== search.value) {
    change({ q: value.trim() || undefined, after: undefined }, true)
  }
})
const display = computed(() => {
  try { return clock(query('zone') || Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC') }
  catch { return clock('UTC') }
})
const focus = computed(() => {
  if (legacy.value) return Math.min(Date.parse(query('end')) || now.value, now.value)
  const date = new Date(query('at'))
  if (date.getUTCFullYear() < 1971 || date.getUTCFullYear() >= 9999 || !Number.isFinite(date.getTime())) return now.value
  return !history.value && date.getTime() < now.value ? now.value : date.getTime()
})
const scale = computed<Scale>(() => {
  const v = query('view')
  return v === 'day' || v === 'week' || v === 'month' ? v : 'timeline'
})
const zoom = computed(() => zooms.find(z => z.value === query(legacy.value ? 'range' : 'hours'))?.value ?? (history.value ? '24' : '12'))
const window = computed(() => {
  const hours = Number(zoom.value)
  let start: number | undefined
  if (legacy.value || (!query('at') && history.value)) {
    start = focus.value - hours * hour * (show.value === 'executed' ? 1 : 0.75)
  } else if (query('anchor') === 'exact') start = focus.value
  return period(display.value, focus.value, scale.value, hours, start)
})
const timeline = computed(() => scale.value === 'timeline')
const hidden = ref(new Set<string>())
const keyOf = (row: PublishedSchedule) => `${row.flowId}:${row.nodeId}`
watch([() => auth.user?.tenantId, search, filter, show, outcome, () => query('after')], () => hidden.value.clear())
const hiddenRows = computed(() => page.value?.schedules.filter(row => hidden.value.has(keyOf(row))) ?? [])
const visibleRows = computed(() => {
  const rows = page.value?.schedules ?? []
  return timeline.value ? rows : rows.filter(row => !hidden.value.has(keyOf(row)))
})
const starts = computed(() => entries(visibleRows.value))
const incomplete = computed(() => new Set(page.value?.incompleteIntervals.map(Date.parse)))
const executionEnd = computed(() => Math.min(window.value.to, serverNow.value))
const totals = computed(() => activity(starts.value))
const counts = computed(() => statuses.map(s => ({
  ...s, count: starts.value.reduce((n, item) => n + (item.bucket.outcomes[s.value] ?? 0), 0),
})).filter(s => s.count))
const iso = (at: number) => new Date(at).toISOString()
const earlier = computed(() => history.value || (scale.value === 'month'
  ? display.value.iso(focus.value).slice(0, 7) > display.value.iso(now.value).slice(0, 7)
  : window.value.from > now.value))
function setActivity(value: string, status?: string) {
  const reset = (value === 'executed' && window.value.from >= now.value)
    || (value === 'upcoming' && window.value.to <= now.value)
  change({ show: value === 'all' ? undefined : value, outcome: status || undefined, after: undefined,
    ...(reset ? { at: undefined, slot: undefined, anchor: undefined } : {}) })
}
function navigate(at?: number, view = scale.value, slot?: number) {
  if (at === undefined) refresh()
  change({ at: at === undefined ? undefined : iso(at), view, slot: slot === undefined ? undefined : iso(slot),
    anchor: view === 'timeline' && at !== undefined ? 'exact' : undefined, after: undefined })
}
function switchView(view: string) {
  const at = legacy.value && query('end') ? iso(focus.value - 1) : query('at')
  change({ view, at: query('slot') || at || undefined, slot: undefined, anchor: undefined, after: undefined })
}
function openHour(at: number) {
  change({ at: iso(at), view: 'timeline', hours: '1', slot: undefined, anchor: undefined, after: undefined })
}
function toggleAgenda(event: Event) {
  if (event.target instanceof HTMLDetailsElement) agenda.value = event.target.open
}
function pick(value: string | number) {
  const date = Date.parse(String(value))
  if (Number.isFinite(date) && (history.value || String(value) >= display.value.iso(now.value))) navigate(display.value.midnight(date))
}
function refresh() {
  now.value = Date.now()
  revision.value++
}
watch(visibility, value => { if (value === 'visible') refresh() })
useIntervalFn(() => { if (visibility.value === 'visible') refresh() }, 60000)

// Inspecting an interval or changing its metric uses the existing page.
// Keep the grid mounted (and keyboard focus intact) for those URL changes.
const requestKey = computed(() => JSON.stringify([route.name, show.value, outcome.value, query('at'), query('anchor'), query('end'), scale.value, zoom.value,
  display.value.timeZone, search.value, filter.value, query('after')]))
watch([() => auth.user?.tenantId, requestKey, revision], async (current, old, cleanup) => {
  if (route.name !== 'flow-schedules') return
  const controller = new AbortController()
  cleanup(() => controller.abort())
  if (current[0] !== old[0] || current[1] !== old[1]) {
    page.value = undefined
    selection.value = undefined
  }
  loading.value = true
  error.value = ''
  try {
    const result = await flowClient.listSchedules({
      activity: history.value ? show.value : '', outcome: outcome.value,
      search: search.value, state: filter.value === 'all' ? '' : filter.value, cursor: query('after'),
      from: iso(window.value.from), to: iso(window.value.to), timezone: display.value.timeZone, granularity: scale.value,
    }, { signal: controller.signal })
    if (!controller.signal.aborted) page.value = result
  } catch (e) {
    if (!controller.signal.aborted) error.value = errorMessage(e)
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}, { immediate: true })
</script>

<template>
  <FlowOverview>
    <div class="space-y-3 text-sm">
      <div class="flex flex-wrap items-center gap-2">
        <SegmentedControl
          :model-value="timeline ? 'timeline' : 'calendar'"
          :options="modes"
          @update:model-value="v => switchView(v === 'calendar' ? 'week' : v)"
        />
        <SegmentedControl
          v-if="auth.operator"
          aria-label="Activity"
          :model-value="show"
          :options="activities"
          @update:model-value="setActivity"
        />
        <Input
          v-model="text"
          type="search"
          class="h-8 min-w-48 flex-1"
          maxlength="200"
          aria-label="Search schedules"
          placeholder="Search flows, triggers or cron…"
        />
        <div class="flex gap-2 max-sm:order-last max-sm:w-full">
          <SimpleSelect
            class="max-sm:flex-1 sm:w-36"
            aria-label="Schedule state"
            :options="states"
            :model-value="filter"
            @update:model-value="v => change({ state: v === 'active' ? undefined : v, after: undefined })"
          />
          <SimpleSelect
            v-if="auth.operator && history"
            class="max-sm:flex-1 sm:w-36"
            aria-label="Run outcome"
            :options="options"
            :model-value="outcome"
            @update:model-value="v => setActivity(v ? 'executed' : show, v)"
          />
        </div>
        <Button
          size="sm"
          variant="outline"
          aria-label="Refresh"
          class="max-sm:ml-auto"
          :disabled="loading"
          @click="refresh"
        >
          <RefreshCw /><span class="max-sm:sr-only">Refresh</span>
        </Button>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <TimezoneSelect
          id="schedule-display-zone"
          class="w-48 max-sm:w-32"
          label="Display time zone"
          :model-value="display.timeZone"
          @update:model-value="zone => change({ zone })"
        />
        <span class="mr-auto font-medium max-sm:text-xs">{{ timeline ? `${display.short(window.from)} – ${display.short(window.to)}` : window.label }}</span>
        <SegmentedControl
          v-if="timeline"
          :model-value="zoom"
          :options="zooms"
          @update:model-value="hours => change({ hours })"
        />
        <template v-else>
          <SegmentedControl
            :model-value="scale"
            :options="scales"
            @update:model-value="switchView"
          />
          <Input
            type="date"
            aria-label="Choose date"
            class="h-8 w-auto"
            :model-value="display.iso(focus)"
            :min="history ? undefined : display.iso(now)"
            :max="show === 'executed' ? display.iso(now) : undefined"
            @update:model-value="pick"
          />
        </template>
        <div class="flex items-center gap-1">
          <Button
            size="icon-sm"
            variant="outline"
            aria-label="Previous period"
            :disabled="!earlier"
            @click="navigate(window.previous)"
          >
            <ChevronLeft />
          </Button>
          <Button
            size="sm"
            variant="outline"
            @click="navigate()"
          >
            {{ timeline ? 'Now' : 'Today' }}
          </Button>
          <Button
            size="icon-sm"
            variant="outline"
            aria-label="Next period"
            :disabled="show === 'executed' && window.to >= now"
            @click="navigate(show === 'executed' && window.next + Number(zoom) * hour >= now && timeline ? undefined : window.next)"
          >
            <ChevronRight />
          </Button>
        </div>
      </div>
      <div
        v-if="error"
        role="alert"
        class="flex flex-wrap items-center gap-2"
      >
        {{ error }}
        <Button
          variant="outline"
          size="sm"
          @click="refresh"
        >
          Retry
        </Button>
        <Button
          v-if="query('after')"
          variant="outline"
          size="sm"
          @click="change({ after: undefined })"
        >
          First page
        </Button>
      </div>
      <p
        v-else-if="!page"
        role="status"
      >
        Loading schedules…
      </p>
      <template v-else>
        <p
          v-if="history && !includesRuns"
          role="alert"
          class="text-muted-foreground"
        >
          Run history is unavailable. Upgrade the server to compare recorded and upcoming starts.
        </p>
        <p
          v-else-if="page.historyExpired"
          role="status"
          class="text-muted-foreground"
        >
          Some run records in this period have expired. Counts include retained runs only.
        </p>
        <p
          v-if="page.incomplete"
          role="alert"
        >
          Some published flows could not be read. Results are incomplete.
        </p>
        <div
          v-if="!page.schedules.length"
          class="py-8 text-center"
        >
          <template v-if="search || query('after') || outcome || (filter !== 'active' && filter !== 'all')">
            No schedules match these filters.
            <Button
              size="sm"
              variant="outline"
              @click="change({ q: undefined, state: undefined, outcome: undefined, after: undefined })"
            >
              Clear filters
            </Button>
          </template>
          <template v-else-if="filter === 'active'">
            {{ show === 'executed' ? 'No retained runs for active schedules in this period.' : 'No active schedules.' }}
            <Button
              variant="outline"
              size="sm"
              @click="change({ state: 'all' })"
            >
              Show all states
            </Button>
          </template>
          <p v-else-if="show === 'executed'">
            No retained scheduled runs in this period.
          </p>
          <p v-else>
            No published schedules. Add a Schedule trigger to a flow and publish it.
          </p>
        </div>
        <template v-else>
          <div class="flex flex-wrap items-center gap-2">
            <h2 class="font-semibold max-sm:sr-only">
              {{ history ? 'Schedule activity' : 'Upcoming scheduled starts' }}
            </h2>
            <span
              v-if="includesRuns"
              class="font-medium tabular-nums"
            >{{ totals.runs }} {{ totals.runs === 1 ? 'run' : 'runs' }}</span>
            <button
              v-for="item in counts"
              :key="item.value"
              class="flex items-center gap-1.5 rounded px-1.5 py-1 text-xs hover:bg-accent"
              :aria-label="`Filter ${item.value} runs`"
              :aria-pressed="outcome === item.value"
              @click="setActivity(outcome === item.value ? 'all' : 'executed', outcome === item.value ? undefined : item.value)"
            >
              <span
                class="size-2 rounded-sm"
                :class="item.color"
              />{{ item.count }} {{ item.value }}
            </button>
            <span
              v-if="show !== 'executed'"
              class="flex items-center gap-1.5 text-xs"
            >
              <span class="size-2.5 rounded-sm border-2 border-primary" />{{ totals.upcoming }}{{ totals.capped ? '+' : '' }} {{ history ? 'upcoming' : 'starts' }}
            </span>
            <span
              class="mr-auto text-xs text-muted-foreground"
              role="status"
            >
              {{ visibleRows.length }} {{ visibleRows.length === 1 ? 'schedule' : 'schedules' }} on this page
            </span>
            <Button
              v-if="includesRuns && window.from < executionEnd && executionEnd - window.from <= 31 * 24 * hour"
              as-child
              size="sm"
              variant="outline"
            >
              <RouterLink :to="{ name: 'executions', query: { source: 'cron', status: outcome || undefined, period: 'custom', from: iso(window.from), to: iso(executionEnd) } }">Executions</RouterLink>
            </Button>
            <Button
              v-if="query('after')"
              variant="outline"
              size="sm"
              @click="change({ after: undefined })"
            >
              First page
            </Button>
            <Button
              v-if="page.nextCursor"
              variant="outline"
              size="sm"
              @click="change({ state: filter, after: page.nextCursor })"
            >
              Next page
            </Button>
          </div>
          <div
            v-if="!timeline && hiddenRows.length"
            class="flex flex-wrap items-center gap-2 text-xs"
          >
            Hidden from calendar:
            <Button
              v-for="row in hiddenRows"
              :key="keyOf(row)"
              size="sm"
              variant="outline"
              class="h-auto max-w-full whitespace-normal"
              :aria-label="`Show ${row.nodeName || row.nodeId} in ${row.flowName}`"
              @click="hidden.delete(keyOf(row))"
            >
              <Eye />
              <span class="min-w-0 wrap-anywhere">{{ row.flowName }} / {{ row.nodeName || row.nodeId }}</span>
            </Button>
            <Button
              v-if="hiddenRows.length > 1"
              size="sm"
              variant="ghost"
              @click="hidden.clear()"
            >
              Show all
            </Button>
          </div>
          <p
            v-if="!starts.length"
            class="text-muted-foreground"
          >
            {{ includesRuns ? 'No recorded runs or upcoming starts' : 'No upcoming starts' }} in this period for the displayed schedules.
          </p>
          <ScheduleTimeline
            v-if="timeline"
            :rows="page.schedules"
            :clock="display"
            :period="window"
            :now="serverNow"
            :activity="show"
            @select="selection = $event"
          />
          <ScheduleCalendar
            v-else
            :entries="starts"
            :clock="display"
            :period="window"
            :now="serverNow"
            :history="includesRuns"
            :executed="show === 'executed'"
            :incomplete="incomplete"
            :focus="focus"
            :selected="Date.parse(query('slot'))"
            :measure="query('measure') === 'schedules' ? 'schedules' : 'starts'"
            @inspect="at => change({ slot: iso(at) }, true)"
            @measure="(value, at) => change({ measure: value === 'starts' ? undefined : value, slot: at === undefined ? undefined : iso(at) }, true)"
            @hide="row => hidden.add(keyOf(row))"
            @day="(at, slot) => navigate(at, 'day', slot)"
            @hour="openHour"
            @select="selection = $event"
          />
          <p class="text-xs text-muted-foreground">
            {{ includesRuns ? 'Recorded runs use creation time and exclude retries.' : '' }}
            {{ timeline ? 'Select a mark for details. Outlines show upcoming starts.' : 'Select an interval, then a trigger to see runs or exact times.' }}
          </p>
          <details
            :open="agenda"
            @toggle="toggleAgenda"
          >
            <summary class="cursor-pointer font-medium">
              {{ timeline ? 'Agenda' : 'Full period agenda' }}
            </summary>
            <ol class="mt-2 max-h-80 divide-y overflow-auto">
              <li
                v-for="entry in starts"
                :key="`${entry.row.flowId}:${entry.row.nodeId}:${entry.bucket.firstAt}`"
              >
                <button
                  class="flex w-full flex-wrap gap-x-4 px-2 py-2 text-left wrap-anywhere hover:bg-accent"
                  @click="selection = entry"
                >
                  <span class="tabular-nums">{{ display.full(Date.parse(entry.bucket.firstAt)) }}</span>
                  <span>{{ entry.row.flowName }} / {{ entry.row.nodeName || entry.row.nodeId }}</span>
                  <strong
                    v-if="recorded(entry.bucket)"
                    :class="{ 'text-destructive': entry.bucket.outcomes.failed }"
                  >{{ outcomeLabel(entry.bucket) }}</strong>
                  <strong v-else>{{ countLabel(entry.bucket.count) }} upcoming</strong>
                </button>
              </li>
            </ol>
          </details>
        </template>
      </template>
    </div>
    <ScheduleRuns
      v-if="runSelection && includesRuns"
      :entry="runSelection"
      :clock="display"
      :outcome="outcome"
      @close="selection = undefined"
    />
    <ScheduleDetail
      v-else-if="selection"
      :selection="selection"
      :display="display"
      @close="selection = undefined"
    />
  </FlowOverview>
</template>
