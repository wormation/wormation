<script setup lang="ts">
import { Background, BaseEdge, ControlButton, Controls, Handle, MiniMap, Position, VueFlow, type EdgeProps, type VueFlowInstance } from '@xyflow/vue'
import { GitBranch, Layers, Puzzle, Server, Workflow } from '@lucide/vue'
import { useResizeObserver } from '@vueuse/core'
import { computed, onBeforeUnmount, useTemplateRef, watch } from 'vue'
import '@xyflow/vue/dist/style.css'
import type { overview } from './dataFlowMap'

const props = defineProps<{ graph: ReturnType<typeof overview>, fullscreen: boolean, selection: string }>()
const emit = defineEmits<{ node: [id: string], edge: [id: string], clear: [] }>()
const icons = { flow: Workflow, group: Layers, system: Server, plugin: Puzzle, dependency: GitBranch, step: GitBranch }
const canvas = useTemplateRef('canvas')
const fitOptions = { padding: 24, maxZoom: 1.3 }
const selectedEdge = computed(() => props.selection ? props.graph.edges.find(e => e.id === props.selection) : undefined)
let viewport: Pick<VueFlowInstance, 'fitView' | 'getViewport' | 'setCenter'> | undefined
function actualSize() {
  if (!viewport || !canvas.value) return
  const { x, y, zoom } = viewport.getViewport()
  const cx = (canvas.value.clientWidth / 2 - x) / zoom
  const cy = (canvas.value.clientHeight / 2 - y) / zoom
  // The center of a fitted graph can be empty, especially between lanes.
  let closest = Infinity
  let center
  for (const { position } of props.graph.nodes) {
    const point = { x: position.x + 128, y: position.y + 38 }
    const distance = Math.hypot(point.x - cx, point.y - cy)
    if (distance < closest) {
      closest = distance
      center = point
    }
  }
  if (center) void viewport.setCenter(center.x, center.y, { zoom: 1 })
}
let frame = 0
// Vue Flow measures its pane on resize but only auto-fits at initialization.
function refit() {
  cancelAnimationFrame(frame)
  frame = requestAnimationFrame(() => {
    const edge = selectedEdge.value
    const nodes = edge ? [{ id: edge.source }, { id: edge.target }] : undefined
    void viewport?.fitView({ ...fitOptions, nodes })
  })
}
useResizeObserver(canvas, refit)
watch([() => props.graph, () => props.selection], refit, { flush: 'post' })
onBeforeUnmount(() => cancelAnimationFrame(frame))

function curve(edge: EdgeProps) {
  const { sourceX: x, sourceY: y, targetX: endX, targetY: endY } = edge
  const mid = (x + endX) / 2
  const bend = typeof edge.data?.bend === 'number' ? edge.data.bend : 0
  return {
    path: `M${x},${y} C${mid},${y + bend} ${mid},${endY + bend} ${endX},${endY}`,
    labelX: mid, labelY: (y + endY) / 2 + bend * 0.75,
  }
}
</script>

<template>
  <div
    ref="canvas"
    class="map relative overflow-hidden rounded-lg border"
    :class="fullscreen ? 'min-h-[max(18rem,52dvh)] flex-1' : 'min-h-[calc(var(--map-height)-2rem)] flex-1'"
  >
    <div class="absolute inset-0">
      <VueFlow
        :nodes="graph.nodes"
        :edges="graph.edges"
        :nodes-draggable="false"
        :nodes-connectable="false"
        :delete-key-code="null"
        :min-zoom="0.01"
        fit-view
        :fit-view-options="fitOptions"
        @init="instance => { viewport = instance; refit() }"
        @node-click="emit('node', $event.node.id)"
        @edge-click="emit('edge', $event.edge.id)"
        @pane-click="emit('clear')"
      >
        <template #node-map="{ id, data }">
          <Handle
            type="target"
            :position="Position.Left"
          />
          <div
            class="map-card flex w-64 items-center gap-3 rounded-lg border bg-card px-3 py-3 text-card-foreground shadow-sm"
            :class="{
              'map-flow': data.kind === 'flow',
              'border-dashed': data.muted,
              'map-endpoint': selectedEdge && (selectedEdge.source === id || selectedEdge.target === id),
            }"
            :title="`${data.title} — ${data.subtitle}`"
          >
            <component
              :is="icons[data.kind]"
              class="size-5 shrink-0 text-[var(--map-accent)]"
            />
            <div class="min-w-0">
              <div class="line-clamp-2 text-sm font-semibold wrap-anywhere">
                {{ data.title }}
              </div>
              <div class="mt-0.5 line-clamp-2 text-[13px] leading-4 wrap-anywhere text-[var(--map-secondary)]">
                {{ data.subtitle }}
              </div>
            </div>
          </div>
          <Handle
            type="source"
            :position="Position.Right"
          />
        </template>
        <template #edge-map="edge">
          <BaseEdge
            v-bind="curve(edge)"
            :style="[edge.style, edge.id === selection && { strokeWidth: 3.5 }]"
            :marker-start="edge.markerStart"
            :marker-end="edge.markerEnd"
            :label="edge.label"
            label-show-bg
            :label-style="{ fill: 'var(--card-foreground)', fontSize: '13px', fontWeight: 500 }"
            :label-bg-style="{ fill: 'var(--card)', stroke: 'var(--map-border)' }"
            :label-bg-padding="[7, 4]"
            :label-bg-border-radius="4"
          />
        </template>
        <Background :gap="20" />
        <MiniMap
          v-if="graph.nodes.length > 12"
          pannable
          zoomable
          node-color="var(--map-accent)"
          mask-color="color-mix(in srgb, var(--background) 70%, transparent)"
          class="hidden rounded-md border sm:block"
          :width="136"
          :height="88"
          bg-color="var(--card)"
        />
        <Controls
          orientation="horizontal"
          :show-interactive="false"
          :fit-view-options="fitOptions"
        >
          <ControlButton
            label="Zoom to 100%"
            @click="actualSize"
          >
            <span class="text-[11px] font-medium">1:1</span>
          </ControlButton>
        </Controls>
      </VueFlow>
    </div>
  </div>
</template>

<style scoped>
.map {
  --map-accent: color-mix(in srgb, var(--primary-text) 80%, var(--foreground));
  --map-secondary: color-mix(in srgb, var(--muted-foreground) 70%, var(--card-foreground));
  --map-border: color-mix(in srgb, var(--card-foreground) 24%, var(--card));
  --xy-background-color: var(--background);
  --xy-background-pattern-color: color-mix(in srgb, var(--foreground) 20%, var(--background));
  --xy-controls-button-background-color: var(--card);
  --xy-controls-button-background-color-hover: var(--muted);
  --xy-controls-button-color: var(--card-foreground);
  --xy-controls-button-color-hover: var(--card-foreground);
  --xy-controls-button-border-color: var(--map-border);
  --xy-handle-background-color: var(--map-secondary);
}
.map :deep(.vue-flow) { color-scheme: inherit; overscroll-behavior: contain; }
.map-card { border-color: var(--map-border); }
.map-endpoint { outline: 3px solid var(--map-accent); outline-offset: 3px; }
.map-flow {
  background: color-mix(in srgb, var(--primary) 10%, var(--card));
  border-color: var(--map-accent);
}
.map :deep(.vue-flow__node) { cursor: pointer; }
.map :deep(.vue-flow__node:is(:focus-visible, :hover, .selected)) {
  outline: 2px solid var(--ring);
  border-radius: var(--radius);
}
.map :deep(.vue-flow__edge:is(:hover, .selected) .vue-flow__edge-path) { stroke-width: 3px !important; }
.map :deep(.vue-flow__controls) { border: 1px solid var(--map-border); border-radius: var(--radius); overflow: hidden; }
.map :deep(.vue-flow__controls-button) { width: 2rem; height: 2rem; }
</style>
