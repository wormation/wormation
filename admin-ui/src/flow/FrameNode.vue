<script setup lang="ts">
import { Handle, NodeResizer, Position, type ResizeParams, useVueFlow } from '@xyflow/vue'
import { ChevronDown, ChevronRight, DatabaseBackup, Group, Plus, Repeat, Settings2, Ungroup } from '@lucide/vue'
import { computed, inject, nextTick, ref, watch } from 'vue'
import { runClient } from '@/api/client'
import { OnError } from '@/gen/wormation/v1/flow_pb'
import { useRunStore } from '@/stores/run'
import { canvasRun } from './nodeData'
import { CACHE, LOOP, LOOP_AXIS_OFFSET, type Tile } from './frames'
import { controlled } from './iteration'
import { lookupMode } from './cache'
import DescriptionIcon from './DescriptionIcon.vue'

const props = defineProps<{ node: Pick<Tile, 'id' | 'data' | 'width' | 'height' | 'selected'>; count: number; readonly: boolean; total?: number }>()
const emit = defineEmits<{ toggle: []; edit: []; add: [HTMLElement]; unwrap: []; 'resize-start': [ResizeParams]; 'resize-end': [ResizeParams] }>()
const loop = computed(() => props.node.data.type === LOOP)
const cache = computed(() => props.node.data.type === CACHE)
const title = computed(() => props.node.data.name || (cache.value ? 'Cache' : loop.value ? 'Loop over items' : 'Node group'))
const cfg = computed(() => props.node.data.config)
const collapsed = computed(() => cfg.value.collapsed === true)
const size = computed(() => Number(cfg.value.batchSize ?? 1))
const run = useRunStore()
const results = inject(canvasRun, undefined)
const state = computed(() => (results?.value.states ?? run.nodes).get(props.node.id))
const status = computed(() => state.value?.status)
const previewItems = computed(() => Number(state.value?.itemCounts.body ?? 0))
const iterations = ref(0)
const { updateNodeInternals } = useVueFlow()
watch(() => [props.node.width, props.node.height], async () => {
  await nextTick()
  updateNodeInternals([props.node.id])
})
watch([() => run.runId, status, () => props.node.id], ([runId, state, nodeId], _, cleanup) => {
  iterations.value = 0
  if (!loop.value || !runId || !state || state === 'skipped' || previewItems.value) return
  const controller = new AbortController()
  let timer: ReturnType<typeof setTimeout> | undefined
  cleanup(() => { controller.abort(); clearTimeout(timer) })
  async function refresh() {
    try {
      const { total } = await runClient.listChildRuns({ runId, nodeId, limit: 1 }, { signal: controller.signal })
      if (!controller.signal.aborted) iterations.value = Number(total)
    } catch { return }
    if (!controller.signal.aborted && run.active) timer = setTimeout(refresh, 1500)
  }
  void refresh()
}, { immediate: true })

function add(event: MouseEvent) {
  if (event.currentTarget instanceof HTMLElement) emit('add', event.currentTarget)
}
</script>

<template>
  <section
    class="frame canvas-node-colors group/canvas-node"
    :style="{ '--axis': `calc(50% - ${collapsed ? 0 : LOOP_AXIS_OFFSET}px)` }"
    :class="{ loop: loop || cache, collapsed, selected: node.selected }"
    :data-tone="loop || cache ? 'teal' : cfg.color"
    :aria-label="title"
  >
    <header class="frame-heading">
      <button
        class="nodrag"
        :aria-label="collapsed ? 'Expand frame' : 'Collapse frame'"
        :aria-expanded="!collapsed"
        @click.stop="emit('toggle')"
      >
        <component :is="collapsed ? ChevronRight : ChevronDown" />
      </button>
      <component :is="cache ? DatabaseBackup : loop ? Repeat : Group" />
      <div class="min-w-0 flex-1">
        <strong class="block truncate text-sm">{{ title }}</strong>
        <div class="truncate text-xs text-muted-foreground">
          <template v-if="cache">
            {{ node.data.disabled ? 'Disabled · Pass through' : `Up to ${cfg.ttlSeconds} s` }}
            <template v-if="!node.data.disabled">
              · {{ lookupMode(cfg) ? cfg.resultField ?? 'result' : `${count} ${count === 1 ? 'step' : 'steps'}` }}
            </template>
            <template v-if="state?.cacheSummary">
              · {{ state.cacheSummary.hits }} {{ state.cacheSummary.hits === 1 ? 'hit' : 'hits' }}
              · {{ state.cacheSummary.misses }} {{ state.cacheSummary.misses === 1 ? 'miss' : 'misses' }}
              <template v-if="state.cacheSummary.bypasses">
                · {{ state.cacheSummary.bypasses }} bypassed
              </template>
            </template>
          </template>
          <template v-else-if="loop && controlled(node.data)">
            {{ cfg.mode === 'pagination' ? `Pagination · ${cfg.source ?? 'Choose source'} → ${cfg.port ?? 'output'}` : `Condition · ${cfg.check === 'while' ? 'While' : 'Until'}` }}
          </template>
          <template v-else-if="loop">
            For each ·
            {{ size === 1 ? 'Each item' : `${size} per batch` }} ·
            {{ cfg.execution === 'parallel' ? `${cfg.concurrency ?? 2} in parallel` : 'Sequential' }}
            <template v-if="cfg.pauseMs">
              · {{ cfg.pauseMs }} ms pause
            </template>
          </template>
          <template v-else>
            {{ count }} {{ count === 1 ? 'node' : 'nodes' }}
          </template>
        </div>
      </div>
      <DescriptionIcon
        v-if="node.data.description?.display === 'icon' && node.data.description.text.trim()"
        :key="node.id"
        :name="title"
        :text="node.data.description.text"
      />
      <button
        v-if="!readonly"
        class="nodrag"
        :title="cache ? 'Unwrap Cache' : loop ? 'Unwrap loop' : 'Ungroup nodes'"
        @click.stop="emit('unwrap')"
      >
        <Ungroup />
      </button>
      <button
        class="nodrag"
        title="Frame settings"
        @click.stop="emit('edit')"
      >
        <Settings2 />
      </button>
      <slot />
    </header>
    <template v-if="loop || cache">
      <NodeResizer
        v-if="loop && !readonly && !collapsed && node.data.frameMinimum"
        :is-visible="node.selected"
        :min-width="node.data.frameMinimum.width"
        :min-height="node.data.frameMinimum.height"
        :max-width="Math.max(10000, node.data.frameMinimum.width)"
        :max-height="Math.max(10000, node.data.frameMinimum.height)"
        color="var(--tone)"
        auto-scale
        @resize-start="emit('resize-start', $event.params)"
        @resize-end="emit('resize-end', $event.params)"
      />
      <Handle
        id="main"
        title="Input"
        type="target"
        :position="Position.Left"
      />
      <Handle
        id="main"
        title="Done"
        type="source"
        :position="Position.Right"
      />
      <Handle
        id="body"
        type="source"
        :position="Position.Right"
        class="body-port"
        :connectable="false"
      />
      <template v-if="cache && node.data.settings?.onError === OnError.ERROR_OUTPUT">
        <Handle
          id="error"
          title="Error"
          type="source"
          :position="Position.Right"
          class="error-port"
        />
        <span
          v-if="!collapsed"
          class="done error-port"
        >Error</span>
      </template>
      <span
        v-if="!collapsed"
        class="done"
      >Done</span>
      <button
        v-if="!collapsed && !readonly && (!cache || !lookupMode(cfg) || !count)"
        class="add nodrag nopan"
        :class="{ empty: !count }"
        :aria-label="cache ? lookupMode(cfg) ? 'Add HTTP Request' : 'Add step inside Cache' : 'Add step inside loop'"
        @click.stop="add"
      >
        <Plus /> <template v-if="!count">
          {{ cache && lookupMode(cfg) ? 'Add HTTP Request' : 'Add a step or drop a node here' }}
        </template>
      </button>
    </template>
    <p
      v-else-if="!count && !collapsed"
      class="empty pointer-events-none text-sm text-muted-foreground"
    >
      Drag nodes here to group them
    </p>
    <p
      v-if="loop && !collapsed && previewItems"
      class="progress p-1 text-muted-foreground"
    >
      Input preview · First batch · {{ previewItems }} {{ previewItems === 1 ? 'item' : 'items' }}
    </p>
    <button
      v-else-if="loop && !collapsed && status && status !== 'skipped'"
      class="progress nodrag"
      :class="{ 'text-destructive': status === 'failed' }"
      @click.stop="emit('edit')"
    >
      {{ status }} · {{ iterations }}<template v-if="total && size && !controlled(node.data)">
        / {{ Math.ceil(total / size) }}
      </template> {{ controlled(node.data) ? 'iterations' : 'batches' }} started · View iterations
    </button>
  </section>
</template>

<style scoped>
.frame {
  --tone: #64748b;
  --node-outline: color-mix(in srgb, var(--foreground) 52%, var(--card));
  position: relative; width: 100%; height: 100%;
  color: var(--foreground); border: 1.5px solid color-mix(in srgb, var(--tone) 65%, var(--border));
  border-radius: 14px; background: color-mix(in srgb, var(--tone) 7%, transparent);
}
.frame[data-tone=teal] { --tone: #0d9488; }
.frame[data-tone=blue] { --tone: #3b82f6; }
.frame[data-tone=amber] { --tone: #d97706; }
.frame.selected { outline: 2px solid var(--primary); outline-offset: 3px; }
.frame-heading {
  display: flex; align-items: center; gap: 7px; padding: 8px 34px 8px 12px;
  border-radius: 12px 12px 0 0; cursor: grab; min-height: 54px;
  background: color-mix(in srgb, var(--tone) 12%, var(--card));
}
.collapsed .frame-heading { height: 100%; border-radius: inherit; }
.frame :deep(svg) { width: 16px; height: 16px; flex-shrink: 0; }
.frame-heading > svg { color: var(--tone); }
button { display: flex; align-items: center; justify-content: center; gap: 5px; padding: 5px; border-radius: 6px; cursor: pointer; }
button:hover { background: var(--accent); }
.frame :deep(.vue-flow__handle) { top: var(--axis); z-index: 6; }
.frame :deep(.body-port) { left: 4px; right: auto; opacity: 0; pointer-events: none; }
.done { position: absolute; top: var(--axis); transform: translateY(-50%); right: 14px; font-size: 11px; }
.frame :deep(.vue-flow__handle.error-port), .frame .done.error-port { top: calc(var(--axis) + 22px); color: var(--destructive); }
.add { position: absolute; right: 60px; top: calc(var(--axis) - 14px); font-size: 13px; border: 1px dashed var(--tone); background: var(--card); }
.empty { position: absolute; inset: 72px 28px 32px; text-align: center; align-content: center; }
.progress { position: absolute; bottom: 4px; left: 12px; font-size: 12px; }
</style>
<style scoped src="./nodePorts.css"></style>
