<script setup lang="ts">
import { ref, watch } from 'vue'
import { panelBodyHeightPx, widthSpanClass, type DashboardPanel } from '@/lib/dashboards'
import { aloneOnRow, type PanelDrop } from '@/lib/dashboardLayout'

const props = defineProps<{
  panels: DashboardPanel[]
  editing: boolean
  resizingId?: string
}>()
const emit = defineEmits<{ move: [from: number, drop: PanelDrop] }>()
interface Row {
  members: number[]
  last: number
  top: number
  height: number
  right: number
}
const grid = ref<HTMLElement>()
const drag = ref<{ from: number; targets: { index: number; top: number }[]; spaces: Row[]; rows: Row[] }>()
const activeTarget = ref<PanelDrop>()

function cards() {
  return Array.from(grid.value?.querySelectorAll<HTMLElement>(':scope > article') ?? [])
}

// Use the browser's actual rows, including responsive column spans. Measure
// only the space outside the body so growing it never feeds back into the sum.
function alignEdges() {
  const heights = new Map<string, number>()
  const measured = cards().map((card, i) => {
    const body = card.querySelector<HTMLElement>(':scope > .panel-body')
    const panel = props.panels[i]
    if (!body || !panel) return
    const height = panelBodyHeightPx(panel)
    const rect = card.getBoundingClientRect()
    const group = `${rect.top}:${height}`
    const total = height + rect.height - body.getBoundingClientRect().height
    heights.set(group, Math.max(heights.get(group) ?? 0, total))
    return { card, group }
  })
  for (const entry of measured) {
    if (entry) entry.card.style.minHeight = `${heights.get(entry.group)}px`
  }
}

watch(() => [grid.value, props.editing, ...props.panels.map(p =>
  `${p.id}:${p.width}:${panelBodyHeightPx(p)}:${p.row_id}:${p.hide_header}`,
)], (_, __, cleanup) => {
  drag.value = undefined
  if (!grid.value || typeof ResizeObserver === 'undefined') return
  let frame = 0
  const observer = new ResizeObserver(() => {
    cancelAnimationFrame(frame)
    frame = requestAnimationFrame(alignEdges)
  })
  observer.observe(grid.value)
  for (const card of cards()) {
    observer.observe(card)
    const body = card.querySelector('.panel-body')
    if (body) observer.observe(body)
  }
  alignEdges()
  cleanup(() => {
    observer.disconnect()
    cancelAnimationFrame(frame)
  })
}, { flush: 'post' })

function startDrag(event: DragEvent, from: number) {
  if (!props.editing || props.resizingId || !grid.value || event.target !== event.currentTarget) return
  if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move'
  const targets: { index: number; top: number }[] = []
  const gap = parseFloat(getComputedStyle(grid.value).rowGap)
  const rows: Row[] = []
  for (const [index, card] of cards().entries()) {
    const top = card.offsetTop
    let row = rows.at(-1)
    if (!row || row.top !== top) {
      row = { members: [], last: index, top, height: 0, right: 0 }
      rows.push(row)
      targets.push({ index, top: index === 0 ? 0 : top - gap / 2 })
    }
    row.members.push(index)
    row.last = index
    row.height = Math.max(row.height, card.offsetHeight)
    row.right = card.offsetLeft + card.offsetWidth + gap / 2
  }
  targets.push({ index: props.panels.length, top: grid.value.clientHeight + gap / 2 })
  const width = grid.value.clientWidth
  const spaces = rows.filter(row => row.right < width && row.last !== from)
  activeTarget.value = undefined
  drag.value = { from, targets, rows, spaces }
}

function beside(event: DragEvent, index: number) {
  const row = drag.value?.rows.find(r => r.members.includes(index))
  if (!row || !drag.value || drag.value.from === index || !(event.currentTarget instanceof HTMLElement)) {
    activeTarget.value = undefined
    return
  }
  const rect = event.currentTarget.getBoundingClientRect()
  const x = (event.clientX - rect.left) / rect.width
  const left = x < 0.45 || (x <= 0.55 && drag.value.from > index)
  activeTarget.value = { kind: 'beside', index, side: left ? 'left' : 'right', row: row.members }
}

function drop() {
  if (!drag.value || !props.editing) return
  const { from } = drag.value
  drag.value = undefined
  if (activeTarget.value) emit('move', from, activeTarget.value)
  activeTarget.value = undefined
}
</script>

<template>
  <div
    ref="grid"
    class="dashboard-grid relative grid grid-cols-12 items-start gap-4"
  >
    <article
      v-for="(panel, idx) in panels"
      :key="panel.id"
      :style="{ gridColumnStart: idx && panel.row_id !== panels[idx - 1]?.row_id ? '1' : undefined }"
      :aria-label="panel.hide_header && !editing ? panel.title : undefined"
      :aria-description="panel.hide_header && !editing ? panel.description : undefined"
      class="relative flex min-w-0 flex-col rounded-xl border bg-card [overflow-wrap:anywhere]"
      :class="[
        widthSpanClass(panel.width),
        editing ? 'border-dashed ring-1 ring-border/40' : '',
        resizingId === panel.id ? 'select-none ring-2 ring-primary/60' : '',
      ]"
      :draggable="editing && !resizingId"
      @dragstart="startDrag($event, idx)"
      @dragend="drag = undefined"
      @dragover.prevent="beside($event, idx)"
      @drop.prevent="beside($event, idx); drop()"
    >
      <slot
        :panel="panel"
        :idx="idx"
        :alone="aloneOnRow(panels, idx)"
      />
      <!-- Include the gap between panels in the left and right drop areas. -->
      <span
        v-if="drag && drag.from !== idx"
        class="absolute inset-y-0 -inset-x-2 z-20"
        aria-hidden="true"
      />
      <span
        v-if="drag && activeTarget?.kind === 'beside' && activeTarget.index === idx"
        class="pointer-events-none absolute inset-y-0 z-20 w-1 rounded-full bg-primary"
        :class="activeTarget.side === 'left' ? 'left-0' : 'right-0'"
      />
    </article>
    <div
      v-for="row in drag?.spaces"
      :key="`beside-${row.last}`"
      class="absolute right-0 flex items-center justify-center overflow-hidden rounded-xl border-2 border-dashed border-primary/40 text-sm font-medium text-primary-text"
      :class="{ 'border-primary bg-primary/10': activeTarget?.kind === 'beside' && activeTarget.index === row.last && activeTarget.side === 'right' }"
      :style="{ top: `${row.top}px`, height: `${row.height}px`, left: `${row.right}px` }"
      aria-hidden="true"
      @dragover.prevent="activeTarget = { kind: 'beside', side: 'right', index: row.last, row: row.members }"
      @drop.prevent="drop"
    >
      Place beside
    </div>
    <div
      v-for="target in drag?.targets"
      :key="target.index"
      class="absolute inset-x-0 z-30 flex h-9 -translate-y-1/2 items-center justify-center"
      :style="{ top: `${target.top}px` }"
      aria-hidden="true"
      @dragover.prevent="activeTarget = { kind: 'row', index: target.index }"
      @dragleave="activeTarget = undefined"
      @drop.prevent="drop"
    >
      <span
        class="pointer-events-none absolute inset-x-0 border-t-2 border-dashed"
        :class="activeTarget?.kind === 'row' && activeTarget.index === target.index ? 'border-primary' : 'border-primary/40'"
      />
      <span
        class="pointer-events-none relative rounded-full border border-primary px-3 py-1 text-xs font-medium"
        :class="activeTarget?.kind === 'row' && activeTarget.index === target.index ? 'bg-primary text-primary-foreground' : 'bg-card text-primary-text'"
      >Drop on own row</span>
    </div>
  </div>
</template>

<style scoped>
.dashboard-grid {
  container: dashboard / inline-size;
}

@container dashboard (min-width: 720px) {
  .panel-one { grid-column: span 2 / span 2; }
}

@container dashboard (min-width: 960px) {
  .panel-one { grid-column: span 1 / span 1; }
}
</style>
