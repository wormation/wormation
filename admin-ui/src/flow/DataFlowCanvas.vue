<script setup lang="ts">
import { Background, BaseEdge, ControlButton, Controls, Handle, MiniMap, Position, VueFlow, type EdgeProps, type VueFlowInstance } from '@xyflow/vue'
import { CircleHelp } from '@lucide/vue'
import DataFlowIcon from './DataFlowIcon.vue'
import { useResizeObserver } from '@vueuse/core'
import { computed, onBeforeUnmount, ref, useTemplateRef, watch } from 'vue'
import '@xyflow/vue/dist/style.css'
import type { overview } from './dataFlowMap'

const props = defineProps<{ graph: ReturnType<typeof overview>, fullscreen: boolean, selection: string, preview: string, steps: boolean, related?: { nodes: string[], edges: string[] } }>()
const emit = defineEmits<{ node: [id: string], edge: [id: string], preview: [id: string], clear: [] }>()
const canvas = useTemplateRef('canvas')
const narrow = ref(false)
const vertical = computed(() => {
  if (!narrow.value || props.steps || !props.graph.edges.length) return false
  let width = 0
  let height = 0
  for (const { position } of props.graph.nodes) {
    width = Math.max(width, position.x + 256)
    height = Math.max(height, position.y + 110)
  }
  return width > height * 2.5
})
const nodes = computed(() => vertical.value ? props.graph.nodes.map(node => ({
  ...node, position: { x: node.position.y * 2.5, y: node.position.x * 0.48 },
})) : props.graph.nodes)
const fitOptions = computed(() => ({
  padding: narrow.value ? { x: 16, top: 16, bottom: 60 } : 36,
  maxZoom: 1.3,
}))
const selectedEdge = computed(() => props.selection ? props.graph.edges.find(e => e.id === props.selection) : undefined)
const previewEdge = computed(() => !props.selection && props.preview ? props.graph.edges.find(e => e.id === props.preview) : undefined)
const highlighted = computed(() => {
  if (props.related?.nodes.length) return props.related.nodes
  const edge = selectedEdge.value
  if (edge) return [edge.source, edge.target]
  return props.selection && props.graph.nodes.some(n => n.id === props.selection) ? [props.selection] : []
})
const dimmed = computed(() => !!(selectedEdge.value || previewEdge.value || props.related?.nodes.length))
function edgeStyle(id: string) {
  if (!dimmed.value) return undefined
  const strong = props.related?.nodes.length
    ? props.related.edges.includes(id) : id === (selectedEdge.value ?? previewEdge.value)?.id
  return strong ? { strokeWidth: 3 } : { opacity: 0.25 }
}
let viewport: Pick<VueFlowInstance, 'fitView' | 'getViewport' | 'setCenter'> | undefined
function actualSize() {
  if (!viewport || !canvas.value) return
  const { x, y, zoom } = viewport.getViewport()
  const cx = (canvas.value.clientWidth / 2 - x) / zoom
  const cy = (canvas.value.clientHeight / 2 - y) / zoom
  // The center of a fitted graph can be empty, especially between lanes.
  let closest = Infinity
  let center
  for (const { position } of nodes.value) {
    const point = { x: position.x + 128, y: position.y + 38 }
    const distance = Math.hypot(point.x - cx, point.y - cy)
    if (distance < closest) {
      closest = distance
      center = point
    }
  }
  if (center) void viewport.setCenter(center.x, center.y, { zoom: 1 })
}
// Vue Flow focuses nodes and lines but does not report Enter as a click.
function pressEnter({ target }: KeyboardEvent) {
  if (!(target instanceof Element)) return
  const id = target.getAttribute('data-id')
  if (id && target.matches('.vue-flow__node')) emit('node', id)
  else if (id && target.matches('.vue-flow__edge')) emit('edge', id)
}
let frame = 0
// Vue Flow measures its pane on resize but only auto-fits at initialization.
function refit() {
  cancelAnimationFrame(frame)
  frame = requestAnimationFrame(() => {
    // On small maps zooming to a route only pushes its neighbors offscreen.
    const keepContext = (selectedEdge.value || props.related?.nodes.length) && !props.steps && nodes.value.length <= 4
    const targets = !keepContext && highlighted.value.length ? highlighted.value.map(id => ({ id })) : undefined
    void viewport?.fitView({ ...fitOptions.value, nodes: targets })
  })
}
useResizeObserver(canvas, ([entry]) => {
  narrow.value = entry.contentRect.width < 580
  refit()
})
watch([() => props.graph, () => props.selection, () => props.related], refit, { flush: 'post' })
onBeforeUnmount(() => cancelAnimationFrame(frame))

function curve(edge: EdgeProps) {
  const { sourceX: x, sourceY: y, targetX: endX, targetY: endY } = edge
  const mid = (x + endX) / 2
  const bend = typeof edge.data?.bend === 'number' ? edge.data.bend : 0
  if (vertical.value) {
    const midY = (y + endY) / 2
    const via = typeof edge.data?.via === 'number' ? edge.data.via * 2.5 + bend / 3 : undefined
    return {
      path: via === undefined
        ? `M${x},${y} C${x + bend},${midY} ${endX + bend},${midY} ${endX},${endY}`
        : `M${x},${y} C${x},${y + 40} ${via},${y + 20} ${via},${y + 54} V${endY - 54} C${via},${endY - 20} ${endX},${endY - 40} ${endX},${endY}`,
      labelX: mid, labelY: midY,
    }
  }
  if (typeof edge.data?.via === 'number') {
    const top = edge.data.via + bend / 3
    return {
      path: `M${x},${y} C${x + 56},${y} ${x + 24},${top} ${x + 72},${top} H${endX - 72} C${endX - 24},${top} ${endX - 56},${endY} ${endX},${endY}`,
      labelX: mid, labelY: top,
    }
  }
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
        :key="String(vertical)"
        :nodes="nodes"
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
        @edge-mouse-enter="emit('preview', $event.edge.id)"
        @edge-mouse-leave="emit('preview', '')"
        @pane-click="emit('clear')"
        @keydown.enter="pressEnter"
      >
        <template #node-map="{ id, data }">
          <Handle
            type="target"
            :position="vertical ? Position.Top : Position.Left"
          />
          <div
            class="map-card flex w-64 items-center gap-3 border bg-card p-3.5 text-card-foreground"
            :class="{
              'rounded-xl': data.kind !== 'flow',
              'map-flow rounded-full pr-6': data.kind === 'flow',
              'map-focus': data.focused,
              'border-dashed': data.muted && steps,
              'map-endpoint': highlighted.includes(id),
              'map-preview': previewEdge && (previewEdge.source === id || previewEdge.target === id),
              'map-muted': dimmed && !highlighted.includes(id) && previewEdge?.source !== id && previewEdge?.target !== id,
            }"
            :title="[data.title, data.subtitle, data.hint, data.muted && !steps ? 'Inactive' : ''].filter(Boolean).join(' · ')"
          >
            <DataFlowIcon
              :kind="data.kind"
              :service="data.service"
              class="size-10"
            />
            <div class="min-w-0">
              <div class="line-clamp-2 text-[15px] leading-5 font-semibold tracking-tight wrap-anywhere">
                {{ data.title }}
              </div>
              <div class="map-subtitle mt-1 line-clamp-2 text-[13px] leading-4 wrap-anywhere text-[var(--map-secondary)]">
                {{ data.subtitle }}
              </div>
            </div>
            <CircleHelp
              v-if="data.hint"
              class="ml-auto size-3.5 shrink-0 self-start text-[var(--map-secondary)]"
              aria-hidden="true"
            />
          </div>
          <Handle
            type="source"
            :position="vertical ? Position.Bottom : Position.Right"
          />
        </template>
        <template #edge-map="edge">
          <BaseEdge
            v-bind="curve(edge)"
            :style="[edge.style, edgeStyle(edge.id)]"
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
  --xy-background-color: color-mix(in srgb, var(--muted) 30%, var(--background));
  --xy-background-pattern-color: color-mix(in srgb, var(--foreground) 16%, var(--background));
  --xy-controls-button-background-color: var(--card);
  --xy-controls-button-background-color-hover: var(--muted);
  --xy-controls-button-color: var(--card-foreground);
  --xy-controls-button-color-hover: var(--card-foreground);
  --xy-controls-button-border-color: var(--map-border);
  --xy-handle-background-color: var(--map-secondary);
}
.map :deep(.vue-flow) { color-scheme: inherit; overscroll-behavior: contain; }
.map-card {
  border-color: color-mix(in srgb, var(--card-foreground) 17%, var(--card));
  box-shadow: 0 2px 3px #1421350a, 0 5px 14px #1421350a;
}
.map-flow { background: color-mix(in srgb, var(--primary) 6%, var(--card)); }
.map :deep(.vue-flow__handle) { opacity: 0; }
.map-card:hover, .map-preview, .map-endpoint {
  border-color: var(--map-accent);
  box-shadow: 0 0 0 4px color-mix(in srgb, var(--map-accent) 15%, transparent);
}
.map-muted { opacity: .48; }
@media (prefers-reduced-motion: no-preference) {
  .map-card { transition: opacity .16s, border-color .16s, box-shadow .16s; }
}
.map-focus {
  background: color-mix(in srgb, var(--primary) 10%, var(--card));
  border-color: var(--map-accent);
}
.map :deep(.vue-flow__node) { cursor: pointer; }
.map :deep(.vue-flow__node:focus-visible) {
  outline: 2px solid var(--ring);
  border-radius: var(--radius);
}
.map :deep(.vue-flow__edge:is(:hover, .selected) .vue-flow__edge-path) { stroke-width: 3px !important; }
.map :deep(.vue-flow__controls) { border: 1px solid var(--map-border); border-radius: var(--radius); overflow: hidden; }
.map :deep(.vue-flow__controls-button) { width: 2rem; height: 2rem; }
</style>
