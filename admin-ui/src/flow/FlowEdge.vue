<script setup lang="ts">
import { type Edge, type EdgeProps, EdgeToolbar, SmoothStepEdge, StraightEdge, getSmoothStepPath } from '@xyflow/vue'
import { Link2, Plus, Trash2 } from '@lucide/vue'
import { computed, inject } from 'vue'

import { useRunStore } from '@/stores/run'

import type { EdgeData } from './convert'
import { canvasRun } from './nodeData'
import type { XY } from './quickAdd'
import { edgeItems } from './runview'

const props = withDefaults(defineProps<EdgeProps<Edge<EdgeData>> & {
  borderRadius?: number
  offset?: number
  stepPosition?: number
  showActions: boolean
  animateRouting: boolean
  /** A Link Out to Link In pairing. It takes no node in between. */
  link: boolean
  canConvert: boolean
}>(), { borderRadius: undefined, offset: undefined, stepPosition: undefined })

const run = useRunStore()
const emit = defineEmits<{
  insert: [position: XY, button: HTMLButtonElement]
  convert: []
  remove: []
}>()
const results = inject(canvasRun, undefined)
const states = computed(() => results?.value.states ?? run.nodes)
const recorded = computed(() => !!results?.value.recorded.has(props.source))
const items = computed(() => edgeItems(states.value, { source: props.source, sourceHandle: props.sourceHandleId }))
const routed = computed(() => (items.value ?? 0) > 0)
const edgeLabel = computed(() => {
  const count = items.value
  return count === undefined ? props.label : `${count} item${count === 1 ? '' : 's'}`
})
const showPulse = computed(() => {
  if (!props.animateRouting || !routed.value || recorded.value) return false
  const target = states.value.get(props.target)
  return !!target && !target.reusedFrom
})
const geometry = computed(() => {
  const [path, x, y] = getSmoothStepPath(props)
  return { path, x, y }
})

function insert(event: MouseEvent) {
  if (event.currentTarget instanceof HTMLButtonElement) {
    const { x, y } = geometry.value
    emit('insert', { x, y }, event.currentTarget)
  }
}
</script>

<template>
  <g :class="{ 'routed-edge': routed, 'recorded-edge': routed && recorded, 'link-edge': link }">
    <StraightEdge
      v-if="sourceHandleId === 'body'"
      v-bind="$props"
      :source-y="targetY"
    />
    <SmoothStepEdge
      v-else
      v-bind="$props"
      :label="edgeLabel"
    />
    <path
      v-if="showPulse"
      :d="geometry.path"
      class="routing-pulse"
      aria-hidden="true"
    />
  </g>
  <EdgeToolbar
    v-if="showActions"
    :edge-id="id"
    :x="geometry.x"
    :y="geometry.y"
    is-visible
    :align-y="edgeLabel ? 'bottom' : 'center'"
    class="nopan nodrag"
    @pointerdown.stop
    @click.stop
    @dblclick.stop
  >
    <div
      role="group"
      aria-label="Connection actions"
      class="flex items-center divide-x overflow-hidden rounded-md border bg-popover text-popover-foreground shadow-sm"
      :class="{ '-translate-y-2': edgeLabel }"
    >
      <button
        v-if="!link"
        type="button"
        data-insert-node
        aria-label="Insert node"
        title="Insert node"
        class="edge-action"
        @click="insert"
      >
        <Plus aria-hidden="true" />
      </button>
      <button
        v-if="canConvert"
        type="button"
        aria-label="Convert to link"
        title="Convert to link"
        class="edge-action"
        @click="emit('convert')"
      >
        <Link2 aria-hidden="true" />
      </button>
      <button
        type="button"
        aria-label="Remove connection"
        title="Remove connection"
        class="edge-action hover:text-destructive"
        @click="emit('remove')"
      >
        <Trash2 aria-hidden="true" />
      </button>
    </div>
  </EdgeToolbar>
</template>

<style scoped>
.routed-edge {
  --xy-edge-stroke: var(--flow-routed-color);
  --xy-edge-stroke-selected: var(--xy-edge-stroke);
  --xy-edge-stroke-width: 3px;
  --flow-edge-arrow: var(--flow-routed-arrow);
}
.recorded-edge :deep(.vue-flow__edge-path) {
  stroke-dasharray: 6 4;
}
.link-edge :deep(.vue-flow__edge-path) {
  stroke-dasharray: 10 7;
}
.routing-pulse {
  fill: none;
  stroke: color-mix(in oklch, var(--xy-edge-stroke) 25%, var(--background));
  stroke-width: 3.5px;
  stroke-linecap: round;
  stroke-dasharray: 1 17;
  pointer-events: none;
  animation: route-items 360ms linear 3 both;
}
@keyframes route-items {
  from {
    stroke-dashoffset: 18;
    opacity: 1;
  }
  75% {
    opacity: 1;
  }
  to {
    stroke-dashoffset: 0;
    opacity: 0;
  }
}
@media (prefers-reduced-motion: reduce) {
  .routing-pulse {
    display: none;
    animation: none;
  }
}
.edge-action {
  display: grid;
  width: 2rem;
  height: 2rem;
  cursor: pointer;
  place-items: center;
}
.edge-action:hover,
.edge-action:focus-visible {
  background-color: var(--accent);
}
.edge-action:focus-visible {
  outline: 2px solid var(--ring);
  outline-offset: -2px;
}
.edge-action svg {
  width: 1rem;
  height: 1rem;
}
@media (any-pointer: coarse) {
  .edge-action {
    width: 2.75rem;
    height: 2.75rem;
  }
}
</style>
