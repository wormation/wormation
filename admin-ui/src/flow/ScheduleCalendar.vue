<script setup lang="ts">
import { ArrowRight, ArrowUp, ChevronRight, Clock3, EyeOff, Layers } from '@lucide/vue'
import { computed, nextTick, ref, useTemplateRef } from 'vue'
import SegmentedControl from '@/components/SegmentedControl.vue'
import { Button } from '@/components/ui/button'
import { busiest, calendarGrid, groupStarts, type Measure, type Slot } from './scheduleCalendar'
import { countLabel, outcomes, recorded, recurrence, type Clock, type Entry, type Period } from './schedules'

const props = defineProps<{
  entries: Entry[]; clock: Clock; period: Period; now: number; focus: number
  selected?: number; measure?: Measure; history?: boolean; executed?: boolean; incomplete?: Set<number>
}>()
const emit = defineEmits<{
  select: [entry: Entry]; day: [at: number, slot?: number]; hour: [at: number]
  inspect: [at: number]; measure: [value: Measure, at?: number]; hide: [row: Entry['row']]
}>()
const month = computed(() => props.period.scale === 'month')
const day = computed(() => props.period.scale === 'day')
const unit = computed(() => month.value ? 'day' : day.value ? 'quarter hour' : 'hour')
const measures = [{ value: 'starts', label: 'Starts' }, { value: 'schedules', label: 'Schedules' }]
const metric = computed(() => props.measure ?? 'starts')
const grid = computed(() => calendarGrid(props.period, props.clock, props.entries))
const enabled = (cell: Slot) => (props.history || cell.until > props.now) && (!props.executed || cell.at < props.now)
const available = computed(() => grid.value.cells.filter((cell): cell is Slot => !!cell && enabled(cell)))
const chronological = computed(() => [...available.value].sort((a, b) => a.at - b.at))
const occupied = computed(() => chronological.value.filter(cell => cell.starts))
const quiet = computed(() => chronological.value.find(cell => cell.at >= props.now && !cell.starts))
const next = computed(() => occupied.value.find(cell => cell.upcoming))
const nextTime = computed(() => next.value?.items.find(i => !recorded(i.bucket))?.bucket.firstAt)
const failure = computed(() => occupied.value.filter(cell => cell.failed).at(-1))
const peak = computed(() => busiest(occupied.value, metric.value))
const limited = computed(() => metric.value === 'starts' && occupied.value.some(cell => cell.capped))
// Monthly buckets include a recorded and/or projected entry per trigger per date. Reserve
// the label for the least frequent trigger on fewer than half the dates.
const highlights = computed(() => {
  const labels = new Map<number, string>()
  if (!month.value) return labels
  for (const cell of occupied.value) {
    let fewest = available.value.length / 2
    for (const { row } of cell.items) {
      const frequency = row.runs.length + row.starts.length
      if (frequency < fewest) {
        fewest = frequency
        labels.set(cell.at, row.nodeName || row.nodeId)
      }
    }
  }
  return labels
})
const selected = computed(() => {
  const date = props.clock.iso(props.focus)
  return available.value.find(cell => cell.at === props.selected)
    ?? occupied.value.find(cell => cell.date === date && cell.at <= props.now && cell.until > props.now)
    ?? busiest(occupied.value.filter(cell => cell.date === date), metric.value)
    ?? failure.value ?? next.value ?? occupied.value.at(-1) ?? available.value.find(cell => cell.date === date) ?? available.value[0]
})
const groups = computed(() => groupStarts(selected.value?.items ?? []))
const panel = useTemplateRef('panel')
const matrix = useTemplateRef('matrix')
const cursor = ref<number>()
const target = computed(() => available.value.find(cell => cell.at === cursor.value) ?? selected.value)
const count = (cell: Slot) => metric.value === 'starts' ? cell.label : cell.schedules
function monthLabel(cell: Slot) {
  if (cell.failed) return `${cell.failed} failed`
  if (cell.runs && cell.upcoming) return `${cell.runs} ran · ${cell.upcoming}${cell.capped ? '+' : ''} due`
  if (cell.runs) return `${cell.runs} recorded`
  const highlight = highlights.value.get(cell.at)
  if (highlight) return highlight
  return metric.value === 'starts'
    ? `${cell.schedules} ${cell.schedules === 1 ? 'schedule' : 'schedules'}`
    : `${cell.label} ${cell.starts === 1 ? 'start' : 'starts'}`
}
function description(cell: Slot) {
  const partial = props.incomplete?.has(cell.at) ? ' · History incomplete' : ''
  if (!cell.starts && partial) return 'History incomplete'
  const suffix = `from ${cell.schedules} ${cell.schedules === 1 ? 'schedule' : 'schedules'}`
  if (!cell.runs) return `${cell.label} ${cell.starts === 1 ? 'start' : 'starts'} ${suffix}${partial}`
  const failed = cell.failed ? ` · ${cell.failed} failed` : ''
  const due = cell.upcoming ? ` · ${cell.upcoming}${cell.capped ? '+' : ''} upcoming` : ''
  return `${cell.runs} ${cell.runs === 1 ? 'run' : 'runs'}${failed}${due} ${suffix}${partial}`
}
const successRate = computed(() => {
  const cell = selected.value
  if (!cell?.runs) return ''
  const succeeded = cell.items.reduce((sum, item) => sum + (item.bucket.outcomes.succeeded ?? 0), 0)
  const finished = succeeded + cell.failed
  if (!finished) return ''
  return `Success rate: ${Number((succeeded / finished * 100).toFixed(1))}% (${succeeded} of ${finished})`
})
const when = (cell: Slot) => month.value ? props.clock.date(cell.at) : `${props.clock.date(cell.at)}, ${props.clock.offset(cell.at)}`
const isNow = (cell: Slot) => cell.at <= props.now && props.now < cell.until
const cellName = (cell: Slot) => `${when(cell)}: ${enabled(cell) ? description(cell) : 'Outside filter'}`
const levels = ['bg-muted/40', 'bg-primary/10', 'bg-primary/20', 'bg-primary/35', 'bg-primary/50']
const low = computed(() => Math.min(...occupied.value.map(cell => cell[metric.value])))
function shade(cell: Slot) {
  const high = peak.value?.[metric.value] ?? 0
  if (cell.failed) return 'bg-destructive/15 text-destructive'
  if (!cell.starts) return levels[0]
  if (low.value === high) return levels[1]
  return levels[1 + Math.floor(3 * (cell[metric.value] - low.value) / (high - low.value))]
}
function focusCell() {
  matrix.value?.querySelector<HTMLButtonElement>('[tabindex="0"]')?.focus()
}
async function hide(item: Entry) {
  if (selected.value) emit('inspect', selected.value.at)
  emit('hide', item.row)
  await nextTick()
  panel.value?.focus({ preventScroll: true })
}
async function choose(cell: Slot, shortcut = false) {
  cursor.value = cell.at
  emit('inspect', cell.at)
  await nextTick()
  if (panel.value) panel.value.scrollTop = 0
  if (matchMedia('(max-width: 899px)').matches) panel.value?.focus()
  else if (shortcut) focusCell()
}
async function move(event: KeyboardEvent, index: number) {
  const cols = grid.value.columns
  const deltas: Record<string, number> = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: cols, ArrowUp: -cols }
  const delta = deltas[event.key]
  if (!delta) return
  event.preventDefault()
  for (let i = index + delta; i >= 0 && i < grid.value.cells.length; i += delta) {
    const cell = grid.value.cells[i]
    if (cell && enabled(cell)) {
      cursor.value = cell.at
      await nextTick()
      focusCell()
      return
    }
  }
}
</script>

<template>
  <section
    aria-label="Schedule calendar"
    class="rounded-md border text-xs tabular-nums"
  >
    <div class="flex flex-wrap items-center gap-2 border-b p-2">
      <SegmentedControl
        aria-label="Count by"
        :model-value="metric"
        :options="measures"
        @update:model-value="value => emit('measure', value === 'schedules' ? 'schedules' : 'starts', selected?.at)"
      />
      <span class="mr-auto text-muted-foreground">per {{ unit }}</span>
      <Button
        v-if="failure"
        size="sm"
        variant="ghost"
        class="text-destructive"
        @click="choose(failure, true)"
      >
        Latest failure
      </Button>
      <Button
        v-if="quiet && next"
        size="sm"
        variant="ghost"
        @click="choose(quiet, true)"
      >
        First empty {{ unit }}
      </Button>
      <Button
        v-if="next && nextTime"
        size="sm"
        variant="ghost"
        @click="choose(next, true)"
      >
        <Clock3 />{{ history && period.from < now ? 'Next start' : 'First start' }} · {{ clock.short(Date.parse(nextTime)) }}
      </Button>
      <Button
        v-if="peak"
        size="sm"
        variant="outline"
        @click="choose(peak, true)"
      >
        <Layers />{{ limited ? 'Highest shown' : `Busiest ${unit}` }} · {{ count(peak) }}
      </Button>
    </div>
    <div class="calendar">
      <div class="min-w-0 p-2">
        <div
          ref="matrix"
          class="matrix"
          :class="{ month, day }"
        >
          <div
            v-if="!month"
            class="self-center text-muted-foreground"
          >
            Time
          </div>
          <template v-if="day">
            <div
              v-for="minute in [':00', ':15', ':30', ':45']"
              :key="minute"
              class="py-2 text-center font-medium"
            >
              {{ minute }}
            </div>
          </template>
          <template v-else>
            <button
              v-for="date in grid.days.slice(0, 7)"
              :key="date.at"
              class="min-w-0 rounded py-1 font-medium enabled:hover:bg-muted"
              :class="{ 'bg-primary/10': !month && isNow(date) }"
              :disabled="month || !enabled(date)"
              :aria-label="month ? clock.weekday(date.at) : `Day ${date.date}`"
              @click="emit('day', date.at)"
            >
              {{ clock.weekday(date.at) }}<span
                v-if="!month"
                class="ml-1"
              >{{ Number(date.date.slice(-2)) }}</span>
              <span
                v-if="!month"
                class="block text-[11px] font-normal text-muted-foreground"
              >{{ enabled(date) ? count(date) : '—' }}</span>
            </button>
          </template>
          <template
            v-for="(cell, index) in grid.cells"
            :key="index"
          >
            <div
              v-if="!month && index % grid.columns === 0"
              class="self-center text-muted-foreground"
            >
              {{ grid.labels[index / grid.columns] }}
            </div>
            <div
              v-if="!cell"
              class="missing rounded-sm"
              title="No local interval at this time"
              aria-label="No local interval at this time"
            />
            <button
              v-else
              class="slot relative min-w-0 rounded-sm focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-ring"
              :class="[!enabled(cell) ? 'text-muted-foreground' : shade(cell),
                       { 'font-semibold': cell.starts && cell[metric] === peak?.[metric], 'opacity-60': month && cell.date.slice(0, 7) !== clock.iso(focus).slice(0, 7) }]"
              :aria-label="cellName(cell)"
              :aria-pressed="selected?.at === cell.at"
              :aria-current="isNow(cell) ? 'time' : undefined"
              :title="cellName(cell)"
              :disabled="!enabled(cell)"
              :tabindex="target?.at === cell.at ? 0 : -1"
              @keydown="move($event, index)"
              @click="choose(cell)"
            >
              <span
                v-if="month"
                class="block text-left font-medium"
              >{{ Number(cell.date.slice(-2)) }}</span>
              <span
                v-if="enabled(cell)"
                :class="{ 'text-muted-foreground': !cell.starts }"
              >
                {{ cell.starts ? count(cell) : incomplete?.has(cell.at) ? '?' : '–' }}
              </span>
              <span
                v-if="cell.runs"
                class="absolute top-1 right-1 size-1.5 rounded-full"
                :class="cell.failed ? 'bg-destructive' : 'bg-foreground/60'"
              />
              <span
                v-if="month && cell.starts"
                class="hidden truncate text-[11px] font-normal lg:block"
              >
                {{ monthLabel(cell) }}
              </span>
            </button>
          </template>
        </div>
        <div class="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-muted-foreground">
          <span class="flex items-center gap-1">
            Fewer <span
              v-for="level in levels"
              :key="level"
              :class="level"
              class="size-3 rounded-xs"
            /> More
          </span>
          <span>– Empty</span>
          <span v-if="history">● Recorded</span>
          <span
            v-if="failure"
            class="text-destructive"
          >● Includes failure</span>
          <span v-if="incomplete?.size">? History incomplete</span>
          <span v-if="!history">Blank: elapsed</span>
          <span v-if="limited">+ Lower bound</span>
          <span class="ml-auto hidden sm:inline">Arrow keys to move · Enter to inspect</span>
        </div>
      </div>
      <aside
        v-if="selected"
        ref="panel"
        tabindex="-1"
        aria-label="Selected interval"
        class="agenda min-w-0 overflow-auto border-border"
      >
        <div class="sticky top-0 z-10 space-y-1 border-b bg-background p-3">
          <div class="flex items-center justify-between gap-2">
            <h3 class="text-base font-semibold">
              {{ clock.date(selected.at) }}
            </h3>
            <Button
              class="min-[900px]:hidden"
              variant="ghost"
              size="sm"
              @click="focusCell"
            >
              <ArrowUp />Grid
            </Button>
          </div>
          <p
            v-if="!month"
            class="text-sm"
          >
            {{ clock.offset(selected.at) }} – {{ clock.offset(selected.until) }}
          </p>
          <p
            aria-live="polite"
            class="text-muted-foreground"
          >
            {{ description(selected) }}
          </p>
          <p
            v-if="successRate"
            class="text-xs"
            title="Among retained successes and failures"
          >
            {{ successRate }}
          </p>
          <div class="flex flex-wrap items-center gap-1 pt-1">
            <Button
              v-if="!day"
              variant="outline"
              size="sm"
              @click="emit('day', selected.at, month ? undefined : selected.at)"
            >
              Open day
            </Button>
            <Button
              v-if="!month"
              variant="outline"
              size="sm"
              @click="emit('hour', selected.at)"
            >
              1h timeline <ArrowRight />
            </Button>
          </div>
        </div>
        <p
          v-if="!groups.length"
          class="p-3 text-muted-foreground"
        >
          {{ selected.until <= now || executed ? 'No retained runs here' : 'No upcoming starts here' }} for the displayed schedules.
        </p>
        <div
          v-for="group in groups"
          :key="group.at"
          class="border-b last:border-b-0"
        >
          <div class="flex items-center gap-2 bg-muted/60 px-3 py-2">
            <strong>{{ clock.seconds(group.at) }}</strong>
            <span v-if="recorded(group.entries[0].bucket)">{{ group.entries.some(item => item.bucket.count > 1) ? 'Recorded from this time' : 'Recorded' }}</span>
            <span v-else-if="group.entries.length > 1">{{ group.entries.length }} start together</span>
            <span v-else>Upcoming</span>
          </div>
          <div
            v-for="item in group.entries"
            :key="`${item.row.flowId}:${item.row.nodeId}`"
            class="flex items-center border-t pr-1"
          >
            <button
              class="flex min-w-0 flex-1 items-center gap-2 py-2.5 pr-1 pl-3 text-left hover:bg-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
              @click="emit('select', item)"
            >
              <span class="min-w-0 flex-1 wrap-anywhere">
                <strong class="block text-sm font-medium">{{ item.row.nodeName || item.row.nodeId || 'Unknown trigger' }}</strong>
                <span class="block">{{ item.row.flowName }}</span>
                <span
                  v-if="recorded(item.bucket)"
                  class="block font-medium"
                >
                  <span
                    v-for="(status, index) in outcomes(item.bucket)"
                    :key="status.value"
                    :class="{ 'text-destructive': status.value === 'failed' }"
                  >{{ index ? ', ' : '' }}{{ item.bucket.outcomes[status.value] }} {{ status.value }}</span>
                </span>
                <span
                  v-else
                  class="block text-muted-foreground"
                >{{ recurrence(item.row) }}</span>
              </span>
              <span
                v-if="!recorded(item.bucket) && item.bucket.count > 1"
                class="rounded bg-muted px-1.5 py-1 font-medium"
              >×{{ countLabel(item.bucket.count) }}</span>
              <ChevronRight class="size-4 shrink-0 text-muted-foreground" />
            </button>
            <Button
              variant="ghost"
              size="icon-sm"
              class="text-muted-foreground"
              title="Hide from calendar"
              :aria-label="`Hide ${item.row.nodeName || item.row.nodeId} in ${item.row.flowName} from calendar`"
              @click="hide(item)"
            >
              <EyeOff />
            </Button>
          </div>
        </div>
      </aside>
    </div>
  </section>
</template>

<style scoped>
.calendar { display: grid; grid-template-columns: minmax(0, 1fr) clamp(20rem, 28vw, 26rem); }
.agenda { border-left-width: 1px; max-height: 41rem; }
.matrix {
  display: grid;
  grid-template-columns: minmax(3rem, max-content) repeat(7, minmax(0, 1fr));
  gap: 3px;
}
.matrix.day { grid-template-columns: minmax(3rem, max-content) repeat(4, minmax(0, 1fr)); }
.matrix.month { grid-template-columns: repeat(7, minmax(0, 1fr)); }
.slot { min-height: 1.3rem; }
.slot:enabled:hover { box-shadow: inset 0 0 0 1px var(--foreground); }
.slot[aria-pressed="true"] { box-shadow: inset 0 0 0 2px var(--foreground); }
.slot[aria-current="time"]::before {
  content: ""; position: absolute; left: 0; top: 0; bottom: 0; width: 3px; background: var(--primary);
}
.month .slot { padding: .5rem; min-height: 5rem; font-size: .875rem; }
.missing { background: repeating-linear-gradient(135deg, transparent 0 3px, var(--border) 3px 5px); }
@media (width >= 900px) and (height <= 1000px) and (pointer: fine) {
  .matrix:not(.month) { row-gap: 2px; }
  .matrix:not(.month) .slot { min-height: clamp(1.125rem, calc((100vh - 28rem) / 24), 1.3rem); }
}
@media (width < 900px) {
  .calendar { grid-template-columns: minmax(0, 1fr); }
  .agenda { border-left: none; border-top-width: 1px; max-height: 65vh; }
  .slot { min-height: 1.65rem; }
  .month .slot { min-height: 3.5rem; padding: 2px; font-size: .75rem; }
  .matrix { font-size: .6875rem; gap: 2px; }
}
</style>
