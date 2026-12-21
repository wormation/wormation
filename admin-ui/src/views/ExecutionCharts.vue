<script setup lang="ts">
import { computed, ref } from 'vue'
import { useRoute } from 'vue-router'
import { Button } from '@/components/ui/button'
import type { ExecutionInterval, ExecutionSummary, GetExecutionStatisticsResponse } from '@/gen/wormation/v1/run_pb'
import { rate, statuses, utc } from './executionStats'

const props = defineProps<{ data: GetExecutionStatisticsResponse; summary: ExecutionSummary }>()
const emit = defineEmits<{ range: [bounds: { from: string; to: string }] }>()
const route = useRoute()
const detail = ref('')
const dayMs = 86400000
const monthFormat = new Intl.DateTimeFormat('en', { month: 'long', year: 'numeric', timeZone: 'UTC' })
const intervalLabel = computed(() => props.data.intervalSeconds === 300 ? '5 minutes' : props.data.intervalSeconds === 3600 ? 'hour' : 'day')
const volume = computed(() => Math.max(1, ...props.data.intervals.map(i => Number(i.summary?.total ?? 0))))
const duration = computed(() => Math.max(0.001, ...props.data.intervals.map(i => i.summary?.averageElapsedSeconds ?? 0)))

function open(interval: ExecutionInterval, status?: string) {
  return { name: 'executions', query: {
    ...route.query, period: 'custom', from: interval.from, to: interval.to,
    status: status ?? route.query.status, cursor: undefined,
  } }
}

function describe(i: ExecutionInterval) {
  const s = i.summary
  if (!s) return ''
  return `${utc(i.from)} – ${utc(i.to)} UTC: ${s.total} runs, ${s.failed} failed of ${s.succeeded + s.failed} eligible (${rate(s.failureRate)}), ${s.expired} expired. Average ${elapsed(s)} (${s.elapsedSamples} samples).`
}

function elapsed(s: ExecutionSummary) {
  return s.averageElapsedSeconds === undefined ? '—' : `${s.averageElapsedSeconds.toFixed(3)} s`
}

const lines = computed(() => [
  { title: 'Failure rate', key: 'failureRate', max: 1, unit: '100%', color: 'text-destructive' },
  { title: 'Average elapsed time', key: 'averageElapsedSeconds', max: duration.value, unit: `${duration.value.toFixed(3)} s`, color: 'text-info' },
] as const)

function monthStart(date: Date, shift = 0) {
  return Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + shift, 1)
}
const firstMonth = computed(() => monthStart(new Date(props.data.from)))
const currentMonth = computed(() => monthStart(new Date()))
function chooseMonth(start: number) {
  emit('range', { from: new Date(start).toISOString(), to: new Date(Math.min(Date.now(), monthStart(new Date(start), 1))).toISOString() })
}
const months = computed(() => {
  const days = new Map(props.data.days.map(i => [utc(i.from).slice(0, 10), i]))
  const result = []
  for (let start = firstMonth.value; start < Date.parse(props.data.to);) {
    const end = monthStart(new Date(start), 1)
    const cells = Array.from({ length: (end - start) / dayMs }, (_, index) => {
      const date = new Date(start + index * dayMs)
      const interval = days.get(date.toISOString().slice(0, 10))
      const s = interval?.summary
      const partial = interval && Date.parse(interval.to) - Date.parse(interval.from) < dayMs
      const label = !s?.total ? 'No runs' : s.failureRate === undefined ? 'No outcomes' : `${s.failed} failed`
      const color = !s?.total ? 'border-dashed' : s.failureRate === undefined ? 'bg-muted'
        : s.failureRate === 0 ? 'bg-success/10' : s.failureRate < 0.1 ? 'bg-destructive/15' : 'bg-destructive/35'
      return { day: index + 1, interval, label, partial, color }
    })
    result.push({ title: monthFormat.format(start), offset: (new Date(start).getUTCDay() + 6) % 7, cells })
    start = end
  }
  return result
})
</script>

<template>
  <section
    class="space-y-6 text-sm tabular-nums"
    aria-label="Execution trends"
  >
    <p
      v-if="!summary.total"
      role="status"
    >
      No executions match these filters.
    </p>
    <div
      v-else
      class="space-y-4"
    >
      <div>
        <h2 class="font-medium">
          Status breakdown
        </h2>
        <div
          class="my-2 flex h-2 overflow-hidden rounded-sm"
          aria-hidden="true"
        >
          <div
            v-for="s in statuses"
            :key="s.value"
            :class="s.color"
            :style="{ width: `${Number(summary[s.value]) / Number(summary.total) * 100}%` }"
          />
        </div>
        <ul class="flex flex-wrap gap-x-5 gap-y-1 text-xs">
          <li
            v-for="s in statuses"
            :key="s.value"
          >
            <span
              class="inline-block size-2"
              :class="s.color"
            /> {{ s.label }} {{ summary[s.value] }} ({{ rate(Number(summary[s.value]) / Number(summary.total)) }})
          </li>
        </ul>
      </div>
      <div
        class="space-y-3"
        @mouseleave="detail = ''"
        @focusout="detail = ''"
      >
        <h2 class="font-medium">
          Execution volume · runs per {{ intervalLabel }}
        </h2>
        <div class="flex h-28 gap-2">
          <div class="flex w-16 shrink-0 flex-col justify-between text-right text-xs text-muted-foreground">
            <span>{{ volume }}</span>0
          </div>
          <div class="flex flex-1 items-end gap-px border-b bg-muted/25">
            <div
              v-for="i in data.intervals"
              :key="i.from"
              class="flex h-full flex-1 flex-col-reverse"
              @mouseenter="detail = describe(i)"
            >
              <template
                v-for="s in statuses"
                :key="s.value"
              >
                <RouterLink
                  v-if="i.summary?.[s.value]"
                  :to="open(i, s.value)"
                  :aria-label="`${s.label}: ${i.summary[s.value]}. ${describe(i)}`"
                  :class="s.color"
                  class="hover:opacity-70 focus-visible:z-10 focus-visible:outline-2"
                  :style="{ height: `${Number(i.summary[s.value]) / volume * 100}%` }"
                  @focus="detail = describe(i)"
                />
              </template>
            </div>
          </div>
        </div>
        <div
          v-for="line in lines"
          :key="line.key"
        >
          <h2 class="mb-1 font-medium">
            {{ line.title }}
          </h2>
          <div class="flex h-20 gap-2">
            <div class="flex w-16 shrink-0 flex-col justify-between text-right text-xs text-muted-foreground">
              <span>{{ line.unit }}</span>0
            </div>
            <div class="relative flex flex-1 border-y bg-muted/25">
              <svg
                class="absolute size-full overflow-visible"
                :class="line.color"
                :viewBox="`0 0 ${data.intervals.length} 100`"
                preserveAspectRatio="none"
                aria-hidden="true"
              >
                <template
                  v-for="(i, n) in data.intervals"
                  :key="i.from"
                >
                  <line
                    v-if="i.summary?.[line.key] !== undefined && data.intervals[n+1]?.summary?.[line.key] !== undefined"
                    :x1="n + .5"
                    :x2="n + 1.5"
                    :y1="100 - 100 * (i.summary[line.key] ?? 0) / line.max"
                    :y2="100 - 100 * (data.intervals[n+1]?.summary?.[line.key] ?? 0) / line.max"
                    vector-effect="non-scaling-stroke"
                    stroke="currentColor"
                    stroke-width="2"
                  />
                </template>
              </svg>
              <div
                v-for="i in data.intervals"
                :key="i.from"
                class="relative flex-1 hover:bg-muted/60"
                @mouseenter="detail = describe(i)"
              >
                <span
                  v-if="i.summary?.[line.key] !== undefined"
                  class="absolute left-1/2 size-1.5 -translate-x-1/2 translate-y-1/2 rounded-full bg-current"
                  :class="line.color"
                  :style="{ bottom: `${100 * (i.summary[line.key] ?? 0) / line.max}%` }"
                />
              </div>
            </div>
          </div>
        </div>
        <div class="flex flex-wrap justify-between gap-1 ps-18 text-xs text-muted-foreground">
          <span>{{ utc(data.from) }}</span><span>Created (UTC)</span><span>{{ utc(data.to) }}</span>
        </div>
        <p class="min-h-10 text-muted-foreground">
          {{ detail || 'Select a status segment to open its runs. Gaps indicate missing outcomes or duration samples.' }}
        </p>
      </div>
    </div>
    <section
      aria-label="Failure calendar"
      class="space-y-3 border-t pt-4"
      @mouseleave="detail = ''"
      @focusout="detail = ''"
    >
      <div class="flex flex-wrap items-center gap-2">
        <h2 class="me-auto font-medium">
          Daily failures (UTC)
        </h2>
        <Button
          size="sm"
          variant="outline"
          @click="chooseMonth(monthStart(new Date(firstMonth), -1))"
        >
          Previous month
        </Button>
        <Button
          size="sm"
          variant="outline"
          @click="chooseMonth(currentMonth)"
        >
          This month
        </Button>
        <Button
          size="sm"
          variant="outline"
          :disabled="firstMonth >= currentMonth"
          @click="chooseMonth(monthStart(new Date(firstMonth), 1))"
        >
          Next month
        </Button>
      </div>
      <div class="flex flex-wrap gap-2 text-xs">
        <span class="bg-success/10 p-1">0%</span><span class="bg-destructive/15 p-1">Over 0%, below 10%</span>
        <span class="bg-destructive/35 p-1">10% or more</span><span class="bg-muted p-1">No outcomes</span>
        <span class="border border-dashed p-1">No runs</span><span class="p-1">* Partial day</span>
      </div>
      <div class="grid gap-5 lg:grid-cols-[repeat(auto-fit,minmax(23rem,1fr))]">
        <div
          v-for="month in months"
          :key="month.title"
        >
          <h3 class="mb-2">
            {{ month.title }}
          </h3>
          <div class="grid grid-cols-7 gap-1 text-center text-xs">
            <span
              v-for="d in ['Mon','Tue','Wed','Thu','Fri','Sat','Sun']"
              :key="d"
            >{{ d }}</span>
            <span
              v-for="n in month.offset"
              :key="`blank-${n}`"
            />
            <template
              v-for="cell in month.cells"
              :key="cell.day"
            >
              <RouterLink
                v-if="cell.interval"
                :to="open(cell.interval)"
                class="rounded-sm border py-1 hover:ring-1 focus-visible:ring-2 focus-visible:ring-ring"
                :class="cell.color"
                :aria-label="`${cell.label}. ${describe(cell.interval)}`"
                @mouseenter="detail = describe(cell.interval)"
                @focus="detail = describe(cell.interval)"
              >
                {{ cell.day }}{{ cell.partial ? '*' : '' }}
                <span class="block text-[10px] leading-tight sm:text-xs">{{ cell.label }}</span>
              </RouterLink>
              <span
                v-else
                class="py-1 text-muted-foreground opacity-60"
              >{{ cell.day }}</span>
            </template>
          </div>
        </div>
      </div>
      <p class="min-h-10 text-muted-foreground">
        {{ detail || 'Choose a day to inspect available snapshots.' }}
      </p>
    </section>
    <details
      v-for="series in [{ name: 'Interval', rows: data.intervals }, { name: 'Daily', rows: data.days }]"
      :key="series.name"
    >
      <summary class="cursor-pointer font-medium">
        {{ series.name }} data table
      </summary>
      <div
        tabindex="0"
        class="overflow-x-auto"
      >
        <table class="w-full whitespace-nowrap text-right text-xs [&_td]:p-2 [&_th]:p-2">
          <caption class="sr-only">
            {{ series.name }} execution statistics
          </caption>
          <thead>
            <tr>
              <th>UTC range</th><th>Total</th><th
                v-for="s in statuses"
                :key="s.value"
              >
                {{ s.label }}
              </th><th>Eligible</th><th>Failed %</th><th>Average (s)</th><th>Samples</th><th>Expired</th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="i in series.rows"
              :key="i.from"
              class="border-t"
            >
              <template v-if="i.summary">
                <th scope="row">
                  <RouterLink
                    class="underline"
                    :to="open(i)"
                  >{{ utc(i.from) }} – {{ utc(i.to) }}</RouterLink>
                </th>
                <td>{{ i.summary.total }}</td>
                <td
                  v-for="s in statuses"
                  :key="s.value"
                >
                  <RouterLink
                    v-if="i.summary[s.value]"
                    class="underline"
                    :to="open(i, s.value)"
                  >{{ i.summary[s.value] }}</RouterLink><span v-else>0</span>
                </td>
                <td>{{ i.summary.failed + i.summary.succeeded }}</td><td>{{ rate(i.summary.failureRate) }}</td>
                <td>{{ elapsed(i.summary) }}</td><td>{{ i.summary.elapsedSamples }}</td><td>{{ i.summary.expired }}</td>
              </template>
            </tr>
          </tbody>
        </table>
      </div>
    </details>
  </section>
</template>
