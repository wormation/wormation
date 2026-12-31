<script setup lang="ts">
import { ChevronLeft, ChevronRight, RefreshCw } from '@lucide/vue'
import { Code, ConnectError } from '@connectrpc/connect'
import { computed, defineAsyncComponent, onUnmounted, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter, type LocationQueryRaw } from 'vue-router'

import { errorMessage, flowClient, runClient } from '@/api/client'
import SimpleSelect from '@/components/SimpleSelect.vue'
import RetentionPolicy from '@/components/RetentionPolicy.vue'
import StatusBadge from '@/components/StatusBadge.vue'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import { formatDuration, formatTime } from '@/flow/runview'
import ExecutionCleanup from '@/flow/ExecutionCleanup.vue'
import type { Execution, ExecutionSummary, GetExecutionStatisticsResponse, ListExecutionsResponse } from '@/gen/wormation/v1/run_pb'
import { change, explain, rate, statuses, utc } from './executionStats'
import ExecutionWorker from './ExecutionWorker.vue'
import type { Flow } from '@/gen/wormation/v1/flow_pb'
import { statusStyle } from '@/lib/status'
import { useAuthStore } from '@/stores/auth'

const route = useRoute()
const router = useRouter()
const auth = useAuthStore()
const ExecutionCharts = defineAsyncComponent(() => import('./ExecutionCharts.vue'))
const statistics = computed(() => route.name === 'execution-statistics')
const sources = [
  { value: 'manual', label: 'Manual' },
  { value: 'webhook', label: 'Webhook' },
  { value: 'cron', label: 'Schedule' },
  { value: 'conversation', label: 'Workflow Chat' },
  { value: 'subflow', label: 'Sub-flow' },
  { value: 'error', label: 'Error flow' },
  { value: 'rss', label: 'RSS' },
  { value: 'file', label: 'File' },
  { value: 'imap', label: 'IMAP' },
  { value: 'kafka', label: 'Kafka' },
  { value: 'mqtt', label: 'MQTT' },
  { value: 'rabbitmq', label: 'RabbitMQ' },
  { value: 'sse', label: 'SSE' },
  { value: 'event', label: 'Event' },
]
const periods = [
  { value: '1h', label: 'Last hour' },
  { value: '24h', label: 'Last 24 hours' },
  { value: '7d', label: 'Last 7 days' },
  { value: 'custom', label: 'Custom range' },
] as const
type Period = (typeof periods)[number]['value']
type Results = { page: ListExecutionsResponse | GetExecutionStatisticsResponse; summary: ExecutionSummary; cursors: string[] }
type ViewState =
  | { kind: 'loading'; previous?: Results }
  | { kind: 'error'; message: string }
  | { kind: 'ready'; results: Results }

const hour = 60 * 60 * 1000
const state = shallowRef<ViewState>({ kind: 'loading' })
const flows = shallowRef<Flow[]>([])
const flowsError = ref('')
const periodDraft = ref<Period>('24h')
const localFrom = ref('')
const localTo = ref('')
const customError = ref('')
let flowRequest: AbortController | undefined
let request: AbortController | undefined

function queryValue(key: string) {
  const value = route.query[key]
  return typeof value === 'string' ? value : ''
}

const period = computed(() => periods.find(({ value }) => value === queryValue('period'))?.value ?? '24h')
const flowId = computed(() => queryValue('flow'))
const source = computed(() => queryValue('source'))
const status = computed(() => queryValue('status'))
const hasFilters = computed(() => Boolean(flowId.value || source.value || status.value || period.value !== '24h'))
const flowOptions = computed(() => {
  const options = flows.value.map(({ id, name }) => ({ value: id, label: name }))
  if (flowId.value && !options.some(({ value }) => value === flowId.value)) {
    options.unshift({ value: flowId.value, label: 'Selected flow' })
  }
  return [{ value: 'all', label: 'All flows' }, ...options]
})
const sourceOptions = computed(() => {
  const options = [{ value: 'all', label: 'All sources' }, ...sources]
  if (source.value && !options.some(({ value }) => value === source.value)) {
    options.push({ value: source.value, label: source.value })
  }
  return options
})
const statusOptions = [{ value: 'all', label: 'All statuses' }, ...statuses]
const summaryResults = computed(() => state.value.kind === 'ready'
  ? state.value.results
  : state.value.kind === 'loading' ? state.value.previous : undefined)
const numbers = new Intl.NumberFormat()
const percent = new Intl.NumberFormat(undefined, { style: 'percent', maximumFractionDigits: 1 })

function elapsed(seconds: number | undefined) {
  return seconds === undefined ? '—' : formatDuration(Math.round(seconds * 1000))
}

function sourceLabel(value: string) {
  return sources.find((option) => option.value === value)?.label ?? value
}

function triggerName(row: Execution) {
  return row.triggerNodeName.trim() || row.triggerNodeId || 'Unknown trigger node'
}

function executionLink(row: Execution, debug = false) {
  return { name: 'flow', params: { id: row.flowId }, query: { [debug ? 'debugExecution' : 'run']: row.id } }
}

function openLabel(row: Execution, copy = false) {
  return `${copy ? 'Copy to canvas: ' : 'Open '}execution of ${row.flowName}, ${formatTime(row.createdAt)}, ${triggerName(row)}`
}

function canDebug(row: Execution) {
  // The flow directory lists standalone flows; package executions can only be inspected.
  return auth.editor && row.hasTriggerOutput && ['succeeded', 'failed', 'cancelled'].includes(row.status)
    && flows.value.some((flow) => flow.id === row.flowId)
}

function setQuery(changes: LocationQueryRaw) {
  void router.push({ path: route.path, query: { ...route.query, ...changes } })
}

function setFilter(key: 'flow' | 'status' | 'source', value: string | undefined) {
  setQuery({ [key]: value === 'all' ? undefined : value })
}

function clearFilters() {
  periodDraft.value = '24h'
  customError.value = ''
  void router.push({ path: route.path })
}

function localDateTime(timestamp: string) {
  const date = new Date(timestamp)
  if (!Number.isFinite(date.getTime())) return ''
  return new Date(date.getTime() - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16)
}

function selectPeriod(value: string | undefined) {
  const selected = periods.find((option) => option.value === value)
  if (!selected) return
  periodDraft.value = selected.value
  customError.value = ''
  if (selected.value === 'custom') {
    const now = new Date()
    localFrom.value = localDateTime(queryValue('from') || new Date(now.getTime() - 24 * hour).toISOString())
    localTo.value = localDateTime(queryValue('to') || now.toISOString())
    return
  }
  setQuery({ period: selected.value === '24h' ? undefined : selected.value, from: undefined, to: undefined })
}

function applyCustomRange() {
  const from = new Date(localFrom.value)
  const to = new Date(localTo.value)
  const span = to.getTime() - from.getTime()
  if (!Number.isFinite(span) || span <= 0 || span > 31 * 24 * hour) {
    customError.value = 'Choose an end after the start, using a range of up to 31 days.'
    return
  }
  customError.value = ''
  setQuery({ period: 'custom', from: from.toISOString(), to: to.toISOString() })
}

function preset() {
  const to = new Date()
  const span = period.value === '1h' ? hour : period.value === '7d' ? 7 * 24 * hour : 24 * hour
  return { from: new Date(to.getTime() - span).toISOString(), to: to.toISOString() }
}

async function load(cursors = [''], fixed?: Results) {
  request?.abort()
  const controller = new AbortController()
  request = controller
  state.value = { kind: 'loading', previous: fixed }
  try {
    const window = fixed && cursors.length > 1 ? { from: fixed.page.from, to: fixed.page.to }
      : { from: queryValue('from'), to: queryValue('to') }
    if (!window.from && !window.to && period.value !== 'custom') {
      await router.replace({ path: route.path, query: { ...route.query, ...preset() } })
      return
    }
    if (!window.from || !window.to) throw new Error('Apply a start and end time for the custom range.')
    const filters = {
      flowId: flowId.value,
      source: source.value,
      status: status.value,
      ...window,
    }
    const options = { signal: controller.signal, timeoutMs: 15_000 }
    const page = statistics.value
      ? await runClient.getExecutionStatistics(filters, options)
      : await runClient.listExecutions({ ...filters, cursor: cursors.at(-1) }, options)
    if (controller.signal.aborted) return
    const summary = fixed?.summary ?? page.summary
    if (!summary) throw new Error('The server did not return an execution summary.')
    state.value = { kind: 'ready', results: { page, summary, cursors } }
  } catch (error) {
    if (!controller.signal.aborted) state.value = { kind: 'error', message: statistics.value && error instanceof ConnectError && error.code === Code.Unimplemented
      ? 'Upgrade the server to see execution statistics.' : errorMessage(error) }
  }
}

function goPage(direction: 'previous' | 'next', results: Results) {
  if (!('nextCursor' in results.page)) return
  const cursors = direction === 'previous'
    ? results.cursors.slice(0, -1)
    : [...results.cursors, results.page.nextCursor]
  void load(cursors, results)
}

watch([period, () => queryValue('from'), () => queryValue('to')], ([value, from, to]) => {
  periodDraft.value = value
  localFrom.value = localDateTime(from)
  localTo.value = localDateTime(to)
  customError.value = ''
}, { immediate: true })
watch([() => route.fullPath, () => auth.user?.tenantId], () => {
  if (route.name === 'executions' || statistics.value) void load()
}, { immediate: true })

async function loadFlows() {
  flowRequest?.abort()
  const controller = new AbortController()
  flowRequest = controller
  flows.value = []
  flowsError.value = ''
  try {
    const response = await flowClient.listFlows({}, { signal: controller.signal, timeoutMs: 8_000 })
    if (!controller.signal.aborted) flows.value = response.flows
  } catch (error) {
    if (!controller.signal.aborted) flowsError.value = errorMessage(error) || 'Try refreshing the page.'
  }
}

function refresh() {
  if (flowsError.value) void loadFlows()
  if (period.value === 'custom') void load()
  else setQuery(preset())
}

watch(() => auth.user?.tenantId, loadFlows, { immediate: true })
onUnmounted(() => {
  request?.abort()
  flowRequest?.abort()
})
</script>

<template>
  <section class="space-y-5 p-5">
    <header class="flex flex-wrap items-center justify-between gap-3">
      <h1 class="me-auto text-2xl font-semibold">
        {{ statistics ? 'Execution statistics' : 'Executions' }}
      </h1>
      <Button
        as-child
        variant="outline"
        size="sm"
      >
        <RouterLink :to="{ name: statistics ? 'executions' : 'execution-statistics', query: { ...route.query, cursor: undefined } }">
          {{ statistics ? 'Back to executions' : 'Statistics' }}
        </RouterLink>
      </Button>
      <Button
        variant="outline"
        size="sm"
        :disabled="state.kind === 'loading'"
        @click="refresh"
      >
        <RefreshCw aria-hidden="true" />
        Refresh
      </Button>
    </header>

    <section
      aria-label="Execution filters"
      class="space-y-3"
    >
      <div class="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <div class="min-w-0 space-y-1.5">
          <Label for="execution-flow">Flow</Label>
          <SimpleSelect
            id="execution-flow"
            class="[&>span]:truncate"
            :model-value="flowId || 'all'"
            :options="flowOptions"
            @update:model-value="setFilter('flow', $event)"
          />
        </div>
        <div class="min-w-0 space-y-1.5">
          <Label for="execution-status">Status</Label>
          <SimpleSelect
            id="execution-status"
            :model-value="status || 'all'"
            :options="statusOptions"
            @update:model-value="setFilter('status', $event)"
          />
        </div>
        <div class="min-w-0 space-y-1.5">
          <Label for="execution-source">Trigger source</Label>
          <SimpleSelect
            id="execution-source"
            :model-value="source || 'all'"
            :options="sourceOptions"
            @update:model-value="setFilter('source', $event)"
          />
        </div>
        <div class="min-w-0 space-y-1.5">
          <Label for="execution-period">Created</Label>
          <SimpleSelect
            id="execution-period"
            :model-value="periodDraft"
            :options="[...periods]"
            @update:model-value="selectPeriod"
          />
        </div>
      </div>
      <p
        v-if="status"
        class="text-sm"
      >
        Rates include only {{ status }} executions.
        <button
          class="underline"
          @click="setFilter('status', 'all')"
        >
          All statuses
        </button>
      </p>
      <p
        v-if="flowsError"
        role="alert"
        class="text-sm text-destructive"
      >
        Could not load flow options. {{ flowsError }}
      </p>
      <form
        v-if="periodDraft === 'custom'"
        class="flex flex-wrap items-end gap-3"
        @submit.prevent="applyCustomRange"
      >
        <div class="min-w-0 space-y-1.5">
          <Label for="execution-from">From</Label>
          <Input
            id="execution-from"
            v-model="localFrom"
            type="datetime-local"
            required
          />
        </div>
        <div class="min-w-0 space-y-1.5">
          <Label for="execution-to">To</Label>
          <Input
            id="execution-to"
            v-model="localTo"
            type="datetime-local"
            required
          />
        </div>
        <Button type="submit">
          Apply
        </Button>
        <p
          v-if="customError"
          role="alert"
          class="w-full text-sm text-destructive"
        >
          {{ customError }}
        </p>
      </form>
      <div
        v-if="hasFilters || periodDraft === 'custom'"
        class="flex justify-end"
      >
        <Button
          variant="link"
          size="sm"
          class="px-0"
          @click="clearFilters"
        >
          Clear filters
        </Button>
      </div>
    </section>

    <section
      v-if="summaryResults"
      aria-labelledby="execution-summary"
      class="space-y-3 rounded-lg border bg-muted/25 px-4 py-3"
    >
      <div>
        <h2
          id="execution-summary"
          class="font-medium"
        >
          All matching executions
        </h2>
        <p class="text-xs text-muted-foreground">
          {{ formatTime(summaryResults.page.from) }} – {{ formatTime(summaryResults.page.to) }} (local time)
          · {{ utc(summaryResults.page.from) }} – {{ utc(summaryResults.page.to) }} UTC
          <span v-if="summaryResults.summary.resolution && summaryResults.summary.resolution !== 'exact'">
            · Includes UTC {{ summaryResults.summary.resolution }} buckets. Bounds include whole matching buckets.
          </span>
        </p>
      </div>
      <dl class="relative flex flex-wrap gap-x-8 gap-y-2 sm:gap-x-16">
        <div>
          <dt class="text-xs text-muted-foreground">
            Total runs
          </dt>
          <dd class="text-xl font-semibold tabular-nums">
            {{ numbers.format(summaryResults.summary.total) }}
          </dd>
        </div>
        <div>
          <dt class="text-xs text-muted-foreground">
            Success rate
          </dt>
          <dd class="text-xl font-semibold tabular-nums">
            {{ summaryResults.summary.successRate === undefined ? '—' : percent.format(summaryResults.summary.successRate) }}
          </dd>
        </div>
        <div class="group">
          <dt class="text-xs text-muted-foreground">
            Failure rate
          </dt>
          <dd
            tabindex="0"
            class="text-xl font-semibold tabular-nums focus-visible:ring-2 focus-visible:ring-ring"
          >
            {{ rate(summaryResults.summary.failureRate) }}<span
              v-if="summaryResults.summary.comparison?.deltaPp !== undefined"
              class="text-base"
            > · {{ change(summaryResults.summary.comparison.deltaPp) }}</span>
            <span class="sr-only z-10 rounded-md border bg-popover p-3 text-sm font-normal text-popover-foreground shadow-sm group-hover:not-sr-only group-focus-within:not-sr-only group-hover:absolute group-focus-within:absolute inset-x-0 top-full">
              {{ explain(summaryResults.summary, summaryResults.page.from, summaryResults.page.to) }}
            </span>
          </dd>
        </div>
        <div>
          <dt class="text-xs text-muted-foreground">
            Avg. elapsed duration
          </dt>
          <dd class="text-xl font-semibold tabular-nums">
            {{ elapsed(summaryResults.summary.averageElapsedSeconds) }}
          </dd>
        </div>
      </dl>
      <dl class="flex flex-wrap gap-x-4 gap-y-1 border-t pt-2 text-xs">
        <div
          v-for="item in statuses"
          :key="item.value"
          class="flex gap-1.5"
        >
          <dt :class="statusStyle(item.value).color">
            {{ item.label }}
          </dt>
          <dd class="font-medium tabular-nums">
            {{ numbers.format(summaryResults.summary[item.value]) }}
          </dd>
        </div>
      </dl>
    </section>

    <ExecutionCharts
      v-if="state.kind === 'ready' && 'intervals' in state.results.page"
      :data="state.results.page"
      :summary="state.results.summary"
      @range="setQuery({ period: 'custom', ...$event })"
    />
    <section
      v-else
      aria-label="Execution results"
    >
      <template v-if="!statistics">
        <div class="mb-2 flex flex-wrap items-center justify-between gap-2">
          <h2 class="font-medium">
            Available snapshots
          </h2>
          <ExecutionCleanup
            v-if="auth.administrator && flowId && flows.some(f => f.id === flowId)"
            :key="flowId"
            :flow-id="flowId"
            @deleted="load()"
          />
        </div>
        <RetentionPolicy
          v-if="flowId && flows.some(f => f.id === flowId)"
          :flow-id="flowId"
          compact
          class="mb-2"
        />
        <p
          v-if="summaryResults?.summary.expired"
          class="mb-2 text-sm text-muted-foreground"
        >
          {{ summaryResults.summary.expired }} matching snapshots expired under retention limits. Their statistics are included above.
        </p>
      </template>
      <p
        v-if="state.kind === 'loading'"
        role="status"
        class="rounded-lg border p-4 text-sm text-muted-foreground"
      >
        Loading executions…
      </p>
      <p
        v-else-if="state.kind === 'error'"
        role="alert"
        class="rounded-lg border border-destructive/30 p-4 text-sm text-destructive"
      >
        Could not load executions. {{ state.message }}
        <button
          class="underline"
          @click="load()"
        >
          Retry
        </button>
      </p>
      <template v-else-if="'executions' in state.results.page">
        <p
          v-if="!state.results.page.executions.length"
          role="status"
          class="rounded-lg border p-4 text-sm text-muted-foreground"
        >
          {{ state.results.cursors.length === 1 ? state.results.summary.expired ? 'No snapshots remain for this selection.' : 'No executions match these filters.' : 'No executions on this page. Refresh to see the latest matches.' }}
        </p>
        <template v-else>
          <div class="hidden overflow-hidden rounded-lg border lg:block">
            <Table>
              <TableCaption class="sr-only">
                Execution history
              </TableCaption>
              <TableHeader>
                <TableRow class="bg-muted/40">
                  <TableHead aria-sort="descending">
                    Created <span class="text-xs">(newest)</span>
                  </TableHead>
                  <TableHead>Flow</TableHead>
                  <TableHead>Status</TableHead>
                  <TableHead>Trigger node</TableHead>
                  <TableHead>Source</TableHead>
                  <TableHead>Worker</TableHead>
                  <TableHead class="text-right">
                    Elapsed
                  </TableHead>
                  <TableHead><span class="sr-only">Execution actions</span></TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                <TableRow
                  v-for="row in state.results.page.executions"
                  :key="row.id"
                >
                  <TableCell class="tabular-nums">
                    <time :datetime="row.createdAt">{{ formatTime(row.createdAt) }}</time>
                  </TableCell>
                  <TableCell class="max-w-56 font-medium whitespace-normal wrap-break-word">
                    {{ row.flowName }}
                  </TableCell>
                  <TableCell><StatusBadge :status="row.status" /></TableCell>
                  <TableCell class="max-w-64 whitespace-normal wrap-break-word">
                    <div class="font-medium">
                      {{ triggerName(row) }}
                    </div>
                    <div
                      v-if="row.triggerNodeType"
                      class="text-xs text-muted-foreground"
                    >
                      {{ row.triggerNodeType }}
                    </div>
                  </TableCell>
                  <TableCell>
                    <div>{{ sourceLabel(row.source) }}</div>
                    <Badge
                      v-if="row.retry"
                      variant="outline"
                    >
                      Retry
                    </Badge>
                  </TableCell>
                  <TableCell class="max-w-48 whitespace-normal">
                    <ExecutionWorker :worker-id="row.workerId" />
                  </TableCell>
                  <TableCell class="text-right tabular-nums">
                    {{ elapsed(row.elapsedSeconds) }}
                  </TableCell>
                  <TableCell class="text-right whitespace-nowrap">
                    <Button
                      as-child
                      size="sm"
                      variant="ghost"
                    >
                      <RouterLink
                        :to="executionLink(row)"
                        :aria-label="openLabel(row)"
                      >Open</RouterLink>
                    </Button>
                    <Button
                      v-if="canDebug(row)"
                      as-child
                      size="sm"
                      variant="ghost"
                    >
                      <RouterLink
                        :to="executionLink(row, true)"
                        :aria-label="openLabel(row, true)"
                      >Copy to canvas</RouterLink>
                    </Button>
                  </TableCell>
                </TableRow>
              </TableBody>
            </Table>
          </div>
          <ul class="space-y-2 lg:hidden">
            <li
              v-for="row in state.results.page.executions"
              :key="row.id"
              class="space-y-2 rounded-lg border p-3 text-sm"
            >
              <div class="flex items-start justify-between gap-2">
                <span class="min-w-0 font-medium wrap-break-word">{{ row.flowName }}</span>
                <StatusBadge :status="row.status" />
              </div>
              <div class="flex justify-between gap-2 text-xs text-muted-foreground">
                <time :datetime="row.createdAt">{{ formatTime(row.createdAt) }}</time>
                <span class="tabular-nums">{{ elapsed(row.elapsedSeconds) }}</span>
              </div>
              <div class="wrap-break-word">
                <div><span class="text-muted-foreground">Trigger node:</span> <span class="font-medium">{{ triggerName(row) }}</span></div>
                <div
                  v-if="row.triggerNodeType"
                  class="text-xs text-muted-foreground"
                >
                  {{ row.triggerNodeType }}
                </div>
              </div>
              <div>
                <span class="text-muted-foreground">Worker:</span> <ExecutionWorker :worker-id="row.workerId" />
              </div>
              <div class="flex items-center justify-between gap-2">
                <div>
                  <span class="text-muted-foreground">Source:</span> {{ sourceLabel(row.source) }}
                  <Badge
                    v-if="row.retry"
                    variant="outline"
                    class="ms-1"
                  >
                    Retry
                  </Badge>
                </div>
                <div class="flex flex-wrap justify-end">
                  <Button
                    as-child
                    size="sm"
                    variant="ghost"
                  >
                    <RouterLink
                      :to="executionLink(row)"
                      :aria-label="openLabel(row)"
                    >Open</RouterLink>
                  </Button>
                  <Button
                    v-if="canDebug(row)"
                    as-child
                    size="sm"
                    variant="ghost"
                  >
                    <RouterLink
                      :to="executionLink(row, true)"
                      :aria-label="openLabel(row, true)"
                    >Copy to canvas</RouterLink>
                  </Button>
                </div>
              </div>
            </li>
          </ul>
        </template>
        <nav
          v-if="state.results.page.executions.length || state.results.cursors.length > 1"
          aria-label="Execution pages"
          class="mt-3 flex flex-wrap items-center justify-between gap-2"
        >
          <span class="text-sm text-muted-foreground">Page {{ state.results.cursors.length }}</span>
          <div class="flex gap-2">
            <Button
              size="sm"
              variant="outline"
              :disabled="state.results.cursors.length === 1"
              @click="goPage('previous', state.results)"
            >
              <ChevronLeft aria-hidden="true" /> Previous
            </Button>
            <Button
              size="sm"
              variant="outline"
              :disabled="!state.results.page.nextCursor"
              @click="goPage('next', state.results)"
            >
              Next <ChevronRight aria-hidden="true" />
            </Button>
          </div>
        </nav>
      </template>
    </section>
  </section>
</template>
