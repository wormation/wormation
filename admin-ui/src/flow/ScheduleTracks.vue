<script setup lang="ts">
import { computed, onMounted, useTemplateRef } from 'vue'
import { hour, type Clock } from './schedules'

const props = defineProps<{
  clock: Clock; period: { from: number; to: number }; now: number; history?: boolean; combined?: boolean
}>()
const timeline = useTemplateRef('timeline')
onMounted(() => {
  const el = timeline.value
  if (!el) return
  if (props.history || (props.combined && props.period.to <= props.now)) el.scrollLeft = el.scrollWidth
  else if (props.combined && props.now > props.period.from) {
    const pinned = el.querySelector('.sticky')?.clientWidth ?? 0
    el.scrollLeft = (el.scrollWidth - pinned) * (props.now - props.period.from) / span.value - (el.clientWidth - pinned) / 2
  }
})
const span = computed(() => props.period.to - props.period.from)
const position = (at: number) => `${100 * (at - props.period.from) / span.value}%`
const ticks = computed(() => {
  const { from, to } = props.period
  const shifted = props.clock.offset(from).split(' ')[1] !== props.clock.offset(to - 1).split(' ')[1]
  const n = span.value === 24 * hour && !shifted ? 12 : 6
  const step = span.value / n
  // Keep the window pinned to Now, but put grid lines on local clock
  // boundaries, including in zones with fractional UTC offsets.
  const local = Date.parse(`${props.clock.iso(from)}T${props.clock.seconds(from)}Z`) + from % 1000
  const first = props.history || props.combined ? from + (step - local % step) % step : from
  const ticks = []
  for (let at = first; at < to; at += step) {
    const label = shifted ? props.clock.offset(at) : props.clock.time(at)
    const overlapsNow = props.now > at && props.now < to && props.now - at < step * 0.75
    ticks.push({ at, label: !overlapsNow && to - at >= step * 0.75 ? label : '' })
  }
  return ticks
})
const dates = computed(() => {
  const { from, to } = props.period
  const dates = []
  let at = from
  while (at < to) {
    const midnight = props.clock.midnight(Date.parse(props.clock.iso(at)) + 24 * hour)
    const until = Math.min(midnight, to)
    if (until <= at) break
    dates.push({ at, label: props.clock.date(at), width: until - at })
    at = until
  }
  return dates
})
const elapsed = computed(() => position(Math.max(props.period.from, Math.min(props.now, props.period.to))))
</script>

<template>
  <div
    ref="timeline"
    class="timeline overflow-auto rounded-md border text-sm tabular-nums"
    aria-label="Schedule timeline"
    role="region"
  >
    <div class="tracks min-w-[54rem] lg:min-w-[66rem]">
      <div class="sticky left-0 z-20 flex items-center justify-between border-b border-r bg-muted px-3 py-2 font-medium">
        Flow / Schedule <span class="text-xs text-muted-foreground">{{ history ? 'Runs' : 'Next due' }}</span>
      </div>
      <div class="-mx-5 border-b bg-muted/50 px-5 text-xs text-muted-foreground">
        <div class="flex border-b text-center font-medium">
          <div
            v-for="date in dates"
            :key="date.at"
            class="min-w-0 truncate border-r py-1 last:border-0"
            :style="{ flex: date.width }"
          >
            {{ date.label }}
          </div>
        </div>
        <div class="relative h-7">
          <div
            v-for="tick in ticks"
            :key="tick.at"
            class="absolute top-0 p-1.5 whitespace-nowrap"
            :class="{ 'text-[10px]': tick.label.includes('GMT') }"
            :style="{ left: position(tick.at) }"
          >
            {{ tick.label }}
          </div>
        </div>
      </div>
      <slot :position="position" />
      <div
        class="pointer-events-none absolute inset-y-0 flex"
        aria-hidden="true"
      >
        <div
          v-for="tick in ticks"
          :key="tick.at"
          class="absolute inset-y-0 border-l border-border/60"
          :style="{ left: position(tick.at) }"
        />
        <div
          v-if="!history"
          class="absolute inset-y-0 left-0 bg-muted-foreground/5"
          :style="{ width: elapsed }"
        />
        <div
          v-if="now >= period.from && (now < period.to || (history && now - period.to < 60000))"
          class="absolute inset-y-0 border-l border-foreground"
          :style="{ left: elapsed }"
        >
          <span
            class="absolute rounded-sm bg-foreground px-1 text-xs text-background"
            :class="history || period.to - now < span / 14 ? 'top-1 right-0' : 'top-1'"
          >Now</span>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.timeline {
  --names: clamp(17rem, 31vw, 28rem);
  scroll-padding-left: calc(var(--names) + 1.25rem);
}
.tracks {
  display: grid;
  position: relative;
  isolation: isolate;
  grid-template-columns: var(--names) minmax(0, 1fr);
  column-gap: 1.25rem;
  padding-right: 1.25rem;
}
.tracks > [aria-hidden] { left: calc(var(--names) + 1.25rem); right: 1.25rem; }
@media (width < 640px) {
  .timeline { --names: 11rem; }
}
</style>
