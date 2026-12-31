<script setup lang="ts">
import { ChevronRight, Clock3, Workflow } from '@lucide/vue'
import { computed, ref } from 'vue'
import type { PublishedSchedule, ScheduleBucket } from '@/gen/wormation/v1/flow_pb'
import { countLabel, outcomeLabel, outcomes, recorded, recurrence, stateLabel, type Clock, type Period, type Selection } from './schedules'
import ScheduleTracks from './ScheduleTracks.vue'

const props = defineProps<{ rows: PublishedSchedule[]; clock: Clock; period: Period; now: number; activity: string }>()
const emit = defineEmits<{ select: [selection: Selection] }>()
const closed = ref(new Set<string>())
function toggle(id: string) {
  if (!closed.value.delete(id)) closed.value.add(id)
}
const groups = computed(() => {
  const flows = new Map<string, PublishedSchedule[]>()
  for (const row of props.rows) {
    const siblings = flows.get(row.flowId) ?? []
    siblings.push(row)
    flows.set(row.flowId, siblings)
  }
  return [...flows].map(([id, rows]) => ({ id, name: rows[0]?.flowName, rows }))
})
const span = computed(() => props.period.to - props.period.from)

// Keep short, irregular intervals from painting over adjacent targets.
function marks(buckets: ScheduleBucket[], combineAll = false) {
  const marks: ScheduleBucket[] = []
  for (const bucket of buckets) {
    const last = marks.at(-1)
    if (last && (combineAll || Date.parse(bucket.firstAt) - Date.parse(last.firstAt) < span.value / (Math.max(last.count, bucket.count) > 9 ? 16 : 26))) {
      last.until = bucket.until
      last.count += bucket.count
      for (const [status, count] of Object.entries(bucket.outcomes)) {
        last.outcomes[status] = (last.outcomes[status] ?? 0) + count
      }
    } else marks.push({ ...bucket, outcomes: { ...bucket.outcomes } })
  }
  return marks
}
const tracks = computed(() => new Map(props.rows.map(row => {
  const past = marks(row.runs)
  const future = marks(row.starts)
  const last = past.at(-1)
  const first = future[0]
  const near = last && first && Date.parse(first.firstAt) - Date.parse(last.firstAt) < span.value / 16
  const points = [...past, ...future].map(bucket => ({
    bucket, offset: near && bucket === last ? '-0.9rem' : near && bucket === first ? '0.9rem' : '0px',
  }))
  return [row, { points, summary: marks(row.runs, true)[0] }]
})))
function inspect(row: PublishedSchedule) {
  const bucket = tracks.value.get(row)?.summary
  if (bucket && (props.activity === 'executed' || row.state === 'historical')) emit('select', { row, bucket })
  else emit('select', { row })
}
</script>

<template>
  <ScheduleTracks
    v-slot="{ position }"
    :clock="clock"
    :period="period"
    :now="now"
    :history="activity === 'executed'"
    :combined="activity === 'all'"
  >
    <template
      v-for="group in groups"
      :key="group.id"
    >
      <button
        class="sticky left-0 z-10 flex min-w-0 items-center gap-2 border-b border-r bg-muted px-3 py-2 text-left font-semibold hover:bg-accent"
        :aria-expanded="!closed.has(group.id)"
        @click="toggle(group.id)"
      >
        <ChevronRight
          class="size-4 shrink-0"
          :class="{ 'rotate-90': !closed.has(group.id) }"
        />
        <Workflow class="size-4 shrink-0 text-muted-foreground" />
        <span class="truncate">{{ group.name }}</span>
        <span class="ml-auto text-xs text-muted-foreground">{{ group.rows.length }}</span>
      </button>
      <div class="-mx-5 border-b bg-muted/60" />
      <template v-if="!closed.has(group.id)">
        <template
          v-for="row in group.rows"
          :key="row.nodeId"
        >
          <button
            class="sticky left-0 z-10 grid min-w-0 gap-1 border-b border-r bg-background px-3 py-2 text-left hover:bg-accent"
            :aria-label="`Inspect ${row.nodeName || row.nodeId || 'Unknown trigger'} in ${row.flowName}`"
            @click="inspect(row)"
          >
            <span class="flex min-w-0 flex-wrap items-center gap-2">
              <Clock3 class="size-3.5 shrink-0 text-muted-foreground" />
              <span class="truncate font-medium">{{ row.nodeName || row.nodeId || 'Unknown trigger' }}</span>
              <span
                v-if="activity === 'executed'"
                class="ml-auto text-xs"
              >{{ tracks.get(row)?.summary?.count }}</span>
              <span
                v-else
                class="ml-auto shrink-0 text-xs"
              >{{ row.nextFireAt ? clock.short(Date.parse(row.nextFireAt)) : '—' }}</span>
            </span>
            <span class="flex flex-wrap justify-between gap-1 text-xs text-muted-foreground">
              <span
                v-if="activity === 'executed' || row.state === 'historical'"
                class="wrap-anywhere"
              >{{ row.nodeId }}</span>
              <span
                v-else
                class="wrap-anywhere"
              >{{ recurrence(row) }}</span>
              <span :class="{ 'font-semibold text-destructive': ['overdue', 'unregistered', 'unavailable'].includes(row.state) }">{{ stateLabel(row) }}</span>
            </span>
          </button>
          <div class="relative border-b before:absolute before:inset-x-[-1.25rem] before:-bottom-px before:border-b before:border-border">
            <button
              v-for="{ bucket: mark, offset } in tracks.get(row)?.points"
              :key="mark.firstAt"
              :style="{ left: position(Date.parse(mark.firstAt)), top: `calc(50% + ${offset})` }"
              class="absolute z-[2] flex h-7 min-w-5 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded hover:bg-primary/15"
              :aria-label="`${row.nodeName || row.nodeId || 'Unknown trigger'}: ${recorded(mark) ? outcomeLabel(mark) : countLabel(mark.count) + ' scheduled'} at or from ${clock.full(Date.parse(mark.firstAt))}`"
              :title="`${clock.full(Date.parse(mark.firstAt))} · ${recorded(mark) ? outcomeLabel(mark) : countLabel(mark.count) + ' upcoming'}`"
              @click="$emit('select', { row, bucket: mark })"
            >
              <template v-if="recorded(mark)">
                <span
                  v-if="mark.count === 1"
                  class="h-6 w-1.5 rounded-xs"
                  :class="outcomes(mark)[0]?.color ?? 'bg-muted-foreground'"
                />
                <span
                  v-else
                  class="flex min-w-5 flex-col overflow-hidden rounded-sm border bg-background text-xs font-semibold"
                >
                  <span class="px-1 py-0.5">{{ mark.count }}</span>
                  <span class="flex h-1.5">
                    <span
                      v-for="item in outcomes(mark)"
                      :key="item.value"
                      class="flex-1"
                      :class="item.color"
                    />
                  </span>
                </span>
              </template>
              <span
                v-else-if="mark.count === 1"
                class="h-6 w-2 rounded-xs border-2 border-primary bg-background"
              />
              <span
                v-else
                class="rounded-sm border border-primary bg-background px-1 py-0.5 text-xs font-semibold"
              >{{ countLabel(mark.count) }}</span>
            </button>
          </div>
        </template>
      </template>
    </template>
  </ScheduleTracks>
</template>
