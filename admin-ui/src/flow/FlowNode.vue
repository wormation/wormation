<script setup lang="ts">
import { Handle, type Node, type NodeProps, NodeResizer, NodeToolbar, type ResizeParams, Position, useVueFlow } from '@xyflow/vue'
import { computed, inject, nextTick, watch } from 'vue'
import { CircleDot, Pin, Plus, TriangleAlert } from '@lucide/vue'

import NodeIcon from '@/components/NodeIcon.vue'
import { statusStyle } from '@/lib/status'
import { useFlowStore } from '@/stores/flows'
import { useRunStore } from '@/stores/run'
import { canvasRun } from './nodeData'

import type { NodeData } from './convert'
import { pinActions } from './pins'
import { linkRole } from './links'
import { loopContext } from './iteration'
import { categoryStyle } from './nodeCategories'
import { outputKey, quickAddKey } from './quickAdd'
import { totalItems } from './runview'
import { ERROR, bypassPort, inputPorts, outputPorts, portLabel } from './schema'

import NoteBody from './NoteBody.vue'
import DescriptionIcon from './DescriptionIcon.vue'
import NotePalette from './NotePalette.vue'
import { stickyNote, NOTE_MIN_WIDTH, NOTE_MIN_HEIGHT, NOTE_MAX_WIDTH, NOTE_MAX_HEIGHT } from './stickyNote'

const props = defineProps<NodeProps<Node<NodeData>> & { breakpoint?: boolean; paused?: boolean; warning?: string; readonly?: boolean; multi?: boolean; resizingNote?: boolean; peers?: string[] }>()
const emit = defineEmits<{ 'resize-start': [ResizeParams]; 'resize-end': [ResizeParams]; 'style-note': [NodeData['config']]; edit: [] }>()
const note = computed(() => stickyNote(props.data.config))
const flows = useFlowStore()
const pins = inject(pinActions, undefined)
const loops = inject(loopContext, undefined)
const controlPort = computed(() => loops?.binding(props.id))
const run = useRunStore()
const { updateNodeInternals } = useVueFlow()
const quickAdd = inject(quickAddKey, undefined)
const target = computed(() => quickAdd?.connectTarget.value?.nodeId === props.id ? quickAdd.connectTarget.value : undefined)
const link = computed(() => linkRole(props.data.type))
const peerCount = computed(() => {
  const count = props.peers?.length ?? 0
  return link.value === 'out' ? `→ ${count} destination${count === 1 ? '' : 's'}` : `← ${count} source${count === 1 ? '' : 's'}`
})
const showStub = (port: string) => link.value !== 'out' && !!quickAdd?.enabled.value && !quickAdd.connectedOutputs.value.has(outputKey(props.id, port))

const type = computed(() => flows.resolve(props.data))
const compiling = computed(() => !type.value && flows.isPluginCompiling(props.data.type))
const name = computed(() => {
  if (props.data.name) return props.data.name
  if (props.data.type === 'core.executeFlow' && props.data.config.mode === 'batches') return 'Loop over items'
  return type.value?.displayName || props.data.type
})
const isNote = computed(() => props.data.type === 'core.note')
const conversion = computed(() => {
  const { format, targetFormat } = props.data.config
  if (props.data.type !== 'core.parseDocument' || typeof format !== 'string') return ''
  const target = typeof targetFormat === 'string' && targetFormat !== 'value' ? `${targetFormat.toUpperCase()} text` : 'Value'
  return `${format.toUpperCase()} → ${target}`
})
// The icon color shows the node's category, the glyph shows its identity.
const accent = computed(() => type.value ? categoryStyle(type.value.category).accent : undefined)
const inputs = computed(() => inputPorts(type.value, props.data.config))
const outputs = computed(() => outputPorts(type.value, props.data.config, props.data.settings, props.data.runtimePorts))
const bypass = computed(() => props.data.disabled
  ? bypassPort(type.value, props.data.config, props.data.runtimePorts) : undefined)
const bypassLabel = computed(() => bypass.value && (portLabel(bypass.value, props.data.config) || bypass.value))
const results = inject(canvasRun, undefined)
const state = computed(() => (results?.value.states ?? run.nodes).get(props.id))
const recorded = computed(() => !!results?.value.recorded.has(props.id))
const missing = computed(() => !!results?.value.missing.has(props.id))
const status = computed(() => state.value?.status === 'succeeded' && state.value.errorCount > 0
  ? 'succeeded_with_errors' : state.value?.status ?? '')
const statusAppearance = computed(() => statusStyle(status.value))
const handleTop = (i: number, n: number) => `${((i + 1) / (n + 1)) * 100}%`
const portHeight = computed(() => `${26 * Math.max(inputs.value.length, outputs.value.length) + 20}px`)

// Port changes require Vue Flow to re-measure the handles.
watch(
  [() => inputs.value.join(','), () => outputs.value.join(',')],
  async () => {
    await nextTick()
    updateNodeInternals([props.id])
  },
)
</script>

<template>
  <div
    class="rm-node canvas-node-colors group/canvas-node"
    :style="isNote ? note.style : { '--node-accent': accent }"
    :title="isNote && data.description?.display !== 'hover' ? id : undefined"
    :class="[status && `is-${status}`, { recorded, selected, trigger: type?.trigger, unknown: !type && !compiling, compiling, note: isNote, 'is-disabled': data.disabled, 'connect-target': target?.valid, 'connect-invalid': target && !target.valid }]"
  >
    <template v-if="isNote && !readonly">
      <NodeResizer
        :is-visible="selected"
        :min-width="NOTE_MIN_WIDTH"
        :min-height="NOTE_MIN_HEIGHT"
        :max-width="NOTE_MAX_WIDTH"
        :max-height="NOTE_MAX_HEIGHT"
        auto-scale
        color="var(--canvas-node-highlight, var(--primary))"
        @resize-start="emit('resize-start', $event.params)"
        @resize-end="emit('resize-end', $event.params)"
      />
      <NodeToolbar
        v-if="selected && !multi && !dragging && !resizingNote"
        :is-visible="true"
      >
        <div
          class="nodrag nopan flex max-w-[90vw] items-center gap-2 rounded-lg border bg-popover p-1.5 text-popover-foreground shadow-md"
          @click.stop
        >
          <NotePalette
            :config="data.config"
            @change="emit('style-note', $event)"
          />
          <button
            type="button"
            class="rounded px-2 py-1 text-sm hover:bg-accent"
            aria-label="Edit note"
            @click="emit('edit')"
          >
            Edit
          </button>
        </div>
      </NodeToolbar>
    </template>
    <div
      class="node-tile"
      :style="{ '--port-height': portHeight }"
    >
      <template
        v-for="(port, i) in inputs"
        :key="`in-${port}`"
      >
        <Handle
          :id="port"
          :title="portLabel(port, data.config) || undefined"
          type="target"
          :connectable="link === 'in' ? false : undefined"
          :class="{ 'paired-port': link === 'in' }"
          :position="Position.Left"
          :style="{ top: handleTop(i, inputs.length) }"
        />
        <span
          v-if="portLabel(port, data.config)"
          class="port-label in"
          :style="{ top: handleTop(i, inputs.length) }"
        >{{ portLabel(port, data.config) }}</span>
      </template>

      <NodeIcon
        v-if="!isNote"
        :name="type?.icon"
        :glyph="type?.customIcon"
        class="icon"
      />
      <template v-if="isNote">
        <div
          v-if="note.showTitle"
          class="flex w-full shrink-0 items-center gap-1.5 text-sm font-semibold"
        >
          <component
            :is="note.type.icon"
            class="size-4 shrink-0 text-[var(--note-accent)]"
            role="img"
            :aria-label="note.type.label"
          />
          <span class="truncate">{{ data.name?.trim() || note.type.title }}</span>
        </div>
        <NoteBody
          :text="note.text"
          :selected="selected"
          :font-size="note.fontSize"
        />
      </template>

      <span
        v-if="warning"
        role="img"
        :aria-label="`Configuration warning: ${warning}`"
        :title="warning"
        class="absolute bottom-1 left-1 rounded bg-card p-0.5 text-[var(--node-warning)]"
      >
        <TriangleAlert
          class="size-4"
          aria-hidden="true"
        />
      </span>
      <button
        v-if="data.pinData"
        class="pin nodrag"
        :disabled="readonly"
        title="Manual runs use pinned data. Open it in Output."
        @click.stop="pins?.show(id)"
        @dblclick.stop
      >
        <Pin
          class="size-3"
          aria-hidden="true"
        /> Pinned
      </button>
      <CircleDot
        v-if="breakpoint || paused"
        class="absolute left-1 top-1 size-4 text-destructive"
        role="img"
        :aria-label="paused ? 'Paused at breakpoint' : 'Breakpoint set'"
      />
      <div
        v-if="paused || status"
        :title="recorded ? `Recorded: ${status.replaceAll('_', ' ')}` : status === 'failed' ? undefined : status.replaceAll('_', ' ')"
        class="run-badge"
      >
        <span
          v-if="recorded && !paused"
          class="sr-only"
        >Recorded:</span>
        <span v-if="paused">Paused</span>
        <component
          :is="statusAppearance.icon"
          v-else
          :class="['size-3.5', { 'motion-safe:animate-spin': statusAppearance.spin }]"
          role="img"
          :aria-label="status.replaceAll('_', ' ')"
          :aria-hidden="status === 'failed' || undefined"
        />
        <span v-if="status === 'failed'">Failed</span>
        <span v-else-if="!paused && (state?.status === 'succeeded' || (state?.status === 'skipped' && totalItems(state) > 0))">{{ totalItems(state) }}</span>
      </div>

      <DescriptionIcon
        v-if="data.description?.display === 'icon' && data.description.text.trim()"
        :key="id"
        :name="name || id"
        :text="data.description.text"
        :class="isNote ? 'absolute top-9 right-1' : data.pinData ? 'absolute top-3 left-2' : 'absolute top-1 left-5'"
      />
      <slot name="actions" />

      <template
        v-for="(port, i) in outputs"
        :key="`out-${port}`"
      >
        <Handle
          :id="port"
          :title="port === bypass ? `Pass-through output: ${bypassLabel}` : portLabel(port, data.config) || undefined"
          type="source"
          :connectable="link === 'out' ? false : undefined"
          :class="{ 'error-port': port === ERROR, 'bypass-port': port === bypass, 'paired-port': link === 'out' }"
          :position="Position.Right"
          :style="{ top: handleTop(i, outputs.length) }"
        >
          <!-- Let the handle start a connection drag from the + as well as the port. -->
          <div
            v-if="showStub(port)"
            class="add-stub-track"
          >
            <button
              type="button"
              class="add-stub nodrag nopan"
              :class="{ 'error-port': port === ERROR }"
              :aria-label="`Add a node after ${name}${portLabel(port, data.config) ? ` (${portLabel(port, data.config)})` : ''}`"
              title="Click or drag to add a connected node"
              @dblclick.stop
              @click.stop="quickAdd?.open(id, port, $event.currentTarget as HTMLElement)"
            >
              <Plus />
            </button>
          </div>
        </Handle>
        <span
          v-if="portLabel(port, data.config) || controlPort === port"
          class="port-label out"
          :class="{ 'error-port': port === ERROR, below: port === ERROR && i === outputs.length - 1 }"
          :style="{ top: handleTop(i, outputs.length) }"
        >{{ controlPort === port ? `${port} ↻ Control` : portLabel(port, data.config) }}</span>
      </template>
    </div>
    <div
      v-if="!isNote"
      class="caption"
    >
      <div
        class="name"
        :title="name"
      >
        {{ name }}
      </div>
      <div
        class="node-id"
        :title="id"
      >
        {{ conversion || id }}
      </div>
      <div
        v-if="link"
        class="text-[0.65rem] text-muted-foreground"
        :title="peers?.join(', ')"
      >
        {{ peerCount }}
      </div>
      <div
        v-if="missing"
        class="text-[0.65rem] text-muted-foreground"
      >
        Not in this execution
      </div>
      <div
        v-if="data.disabled"
        class="bypass-badge"
        :title="bypassLabel ? `Disabled — forwards to ${bypassLabel}` : 'Disabled'"
      >
        {{ bypassLabel ? `Disabled → ${bypassLabel}` : 'Disabled' }}
      </div>
    </div>
  </div>
</template>

<style scoped>
.rm-node {
  --node-outline: color-mix(in srgb, var(--foreground) 52%, var(--card));
  --node-warning: color-mix(in srgb, var(--warning) 72%, var(--foreground));
  width: 108px;
  color: var(--foreground);
}
.node-tile {
  position: relative;
  display: grid;
  place-items: center;
  min-height: max(88px, var(--port-height));
  border: 2px solid var(--node-status, var(--canvas-node-border, var(--node-outline)));
  border-radius: 12px;
  background: var(--card);
  box-shadow: 0 2px 3px rgb(0 0 0 / 10%);
}
.trigger .node-tile {
  border-radius: 36px 12px 12px 36px;
}
.rm-node:hover .node-tile {
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--foreground) 12%, transparent);
}
.rm-node.selected .node-tile {
  box-shadow: 0 0 0 4px color-mix(in srgb, var(--canvas-node-highlight) 48%, transparent);
}
/* Highlight while a connection is dragged onto this node. */
.rm-node.connect-target .node-tile {
  border-color: var(--canvas-node-highlight);
  background: color-mix(in srgb, var(--primary) 10%, var(--card));
  box-shadow: 0 0 0 5px color-mix(in srgb, var(--canvas-node-highlight) 35%, transparent);
}
.rm-node.connect-invalid .node-tile {
  border-color: var(--destructive);
  border-style: dashed;
  box-shadow: 0 0 0 4px color-mix(in srgb, var(--destructive) 22%, transparent);
  cursor: not-allowed;
}
:global(.vue-flow__node:focus-visible .rm-node > .node-tile) {
  outline: 2px solid var(--canvas-node-focus);
  outline-offset: 3px;
}
.unknown {
  --node-status: var(--node-warning);
}
.compiling {
  --node-status: var(--info);
}
.is-running {
  --node-status: var(--info);
}
.is-waiting,
.is-succeeded_with_errors {
  --node-status: var(--node-warning);
}
.is-succeeded {
  --node-status: var(--success);
}
.is-failed {
  --node-status: var(--destructive);
}
.is-failed .node-tile::after {
  position: absolute;
  inset: -2px;
  border: 4px solid var(--destructive);
  border-radius: inherit;
  pointer-events: none;
  content: '';
}
.is-skipped .node-tile,
.is-disabled .node-tile {
  border-style: dashed;
}
.icon {
  width: 2rem;
  height: 2rem;
  color: var(--node-accent, var(--primary));
  stroke-width: 1.75;
}
.unknown .icon {
  color: var(--node-warning);
}
.is-skipped .icon,
.is-disabled .icon {
  color: var(--muted-foreground);
}
.caption {
  width: fit-content;
  max-width: 100%;
  margin: 4px auto 0;
  padding: 2px 4px;
  border-radius: 4px;
  background: var(--background);
  text-align: center;
}
.name {
  font-size: 13px;
  font-weight: 600;
  line-height: 1.2;
  overflow-wrap: anywhere;
}
.caption .name {
  display: -webkit-box;
  overflow: hidden;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 2;
}
.node-id {
  overflow: hidden;
  color: var(--muted-foreground);
  font-size: 11px;
  line-height: 1.4;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.bypass-badge {
  margin-top: 2px;
  padding: 1px 5px;
  overflow: hidden;
  border-radius: 4px;
  background: var(--muted);
  color: var(--muted-foreground);
  font-size: 10px;
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.bypass-port {
  outline: 2px solid var(--primary);
  outline-offset: 1px;
}
/* The other end is chosen in the panel, so this side starts no connection. */
.paired-port {
  opacity: 0;
}
.note {
  width: 100%;
  height: 100%;
  --note-bg: color-mix(in srgb, var(--note-tint) 20%, var(--card));
  --note-fg: var(--foreground);
  --note-border: color-mix(in srgb, var(--note-fg) 36%, var(--note-bg));
  --note-muted: color-mix(in srgb, var(--note-fg) 85%, var(--note-bg));
  --note-accent: color-mix(in srgb, var(--note-tint) 32%, var(--note-fg));
  --note-code-bg: color-mix(in srgb, var(--note-fg) 8%, transparent);
  color: var(--note-fg);
}
.dark .canvas-node-colors.note {
  --note-bg: color-mix(in srgb, var(--note-tint) 15%, var(--card));
}
.note .node-tile {
  display: flex;
  flex-direction: column;
  align-items: start;
  gap: 6px;
  min-height: 88px;
  height: 100%;
  padding: 10px 36px 10px 12px;
  border-color: var(--note-border);
  background: var(--note-bg);
}
.note :deep(.vue-flow__resize-control) { z-index: 4; }
.pin {
  position: absolute;
  top: -11px;
  left: 50%;
  transform: translateX(-50%);
  z-index: 1;
  display: flex;
  align-items: center;
  gap: 3px;
  padding: 2px 7px;
  border: 1px solid var(--primary);
  border-radius: 999px;
  background: var(--card);
  color: var(--primary-text, var(--primary));
  font-size: 11px;
  font-weight: 600;
  line-height: 1.2;
}
.pin:focus-visible {
  outline: 2px solid var(--canvas-node-focus);
  outline-offset: 2px;
}
.recorded .node-tile {
  border-style: dashed;
}
.run-badge {
  position: absolute;
  right: 5px;
  bottom: 5px;
  display: flex;
  align-items: center;
  gap: 3px;
  padding: 2px 4px;
  border-radius: 5px;
  background: var(--muted);
  color: var(--node-status, var(--muted-foreground));
  font-size: 10px;
  font-weight: 600;
  line-height: 1;
  font-variant-numeric: tabular-nums;
}
.run-badge span {
  color: var(--foreground);
}
.is-failed .run-badge {
  background: color-mix(in srgb, var(--destructive) 12%, var(--card));
}
.port-label {
  position: absolute;
  transform: translateY(calc(-100% - 3px));
  color: var(--muted-foreground);
  font-size: 11px;
  line-height: 1;
  pointer-events: none;
  overflow: hidden;
  max-width: 100px;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.port-label.in {
  right: calc(100% + 10px);
}
.port-label.out {
  left: calc(100% + 10px);
}
.port-label.error-port,
:deep(.vue-flow__handle.error-port) {
  color: var(--destructive);
}
.port-label.out.below {
  transform: translateY(3px);
}
/* "+" after an unconnected output: shown on selection, hover, focus and touch devices. */
.add-stub-track {
  --add-stub-gap: 43px;
  position: absolute;
  top: 50%;
  left: 100%;
  padding-left: var(--add-stub-gap);
  transform: translateY(-50%);
  pointer-events: none;
}
/* Keep the button visible while crossing the gap. */
.rm-node:hover .add-stub-track {
  pointer-events: auto;
}
.add-stub {
  position: relative;
  display: grid;
  place-items: center;
  width: 18px;
  height: 18px;
  padding: 0;
  border: 1.5px solid currentColor;
  border-radius: 5px;
  background: var(--card);
  color: var(--node-outline);
  opacity: 0;
  cursor: pointer;
  pointer-events: auto;
  transition: opacity 120ms ease;
}
.add-stub::before {
  position: absolute;
  right: 100%;
  width: var(--add-stub-gap);
  border-top: 1.5px solid currentColor;
  pointer-events: none;
  content: '';
}
.add-stub svg {
  width: 12px;
  height: 12px;
}
.add-stub.error-port {
  color: var(--destructive);
}
.rm-node:hover .add-stub,
.rm-node.selected .add-stub,
.rm-node:focus-within .add-stub,
:global(.vue-flow__node:focus-visible) .add-stub,
.add-stub:focus-visible {
  opacity: 1;
}
.add-stub:hover,
.add-stub:focus-visible {
  border-color: var(--primary);
  color: var(--primary);
  outline: none;
}
@media (any-pointer: coarse) {
  .add-stub {
    opacity: 1;
  }
}
</style>
<style scoped src="./nodePorts.css"></style>
