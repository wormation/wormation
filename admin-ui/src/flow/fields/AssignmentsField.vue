<script setup lang="ts">
import { Plus, X } from '@lucide/vue'
import { useEventListener } from '@vueuse/core'
import { computed, nextTick, ref, watch } from 'vue'

import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'

import { allowMapping, DATA_FIELD, DATA_FIELD_LABEL } from '../dataMapping'
import ExpressionModeField from './ExpressionModeField.vue'
import ReorderHandle from './ReorderHandle.vue'

const props = defineProps<{ nodeId: string; runId?: string; readonly?: boolean }>()
type Assignment = { name: string; value: string; type?: string }
const TYPES = ['auto', 'string', 'number', 'boolean', 'json'].map((t) => ({ value: t, label: t }))

const model = defineModel<Assignment[] | undefined>()
const rows = computed(() => model.value ?? [])
const target = ref<HTMLElement>()
const dragging = ref(false)
const moving = ref<number>()
const destination = ref<number>()

// Keep editor state and focus with the field without persisting UI keys.
const keys = ref<symbol[]>([])
watch(() => rows.value.length, length => {
  while (keys.value.length < length) keys.value.push(Symbol())
  keys.value.length = length
}, { immediate: true })

function move(from: number, to: number) {
  if (props.readonly || from === to || !rows.value[from] || !rows.value[to]) return
  const reordered = [...rows.value]
  reordered.splice(to, 0, ...reordered.splice(from, 1))
  keys.value.splice(to, 0, ...keys.value.splice(from, 1))
  model.value = reordered
}

function remove(index: number) {
  keys.value.splice(index, 1)
  model.value = rows.value.filter((_, i) => i !== index)
}

function startMove(event: DragEvent, index: number) {
  if (props.readonly || !event.dataTransfer) return
  moving.value = index
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData('application/x-wormation-assignment', String(index))
}

// Capture internal moves before a nested value editor can handle the drop.
function rowDrag(event: DragEvent, index: number) {
  if (moving.value === undefined || props.readonly) return
  event.preventDefault()
  event.stopPropagation()
  if (event.type === 'drop') {
    move(moving.value, index)
    clearDrag()
  } else {
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
    destination.value = index
  }
}

function clearDrag() {
  dragging.value = false
  moving.value = undefined
  destination.value = undefined
}
useEventListener('dragend', clearDrag)

function accepts(event: DragEvent) {
  const types = event.dataTransfer?.types
  return !props.readonly && types?.includes(DATA_FIELD_LABEL) && types.includes(DATA_FIELD)
}

function dragOver(event: DragEvent) {
  dragging.value = !!accepts(event)
  allowMapping(event, dragging.value)
}

function dragLeave(event: DragEvent) {
  if (event.relatedTarget instanceof Node && event.currentTarget instanceof Node
    && event.currentTarget.contains(event.relatedTarget)) return
  dragging.value = false
  destination.value = undefined
}

function append(name = '', value = '') {
  model.value = [...rows.value, { name, value, type: 'auto' }]
  void nextTick(() => target.value?.scrollIntoView?.({ block: 'nearest' }))
}

function drop(event: DragEvent) {
  clearDrag()
  // The enclosing parameter also accepts drops to replace the entire array.
  event.stopPropagation()
  if (!accepts(event) || !event.dataTransfer) return
  event.preventDefault()
  const value = event.dataTransfer.getData(DATA_FIELD)
  if (!/^\{\{\s*\S[\s\S]*\}\}$/.test(value)) return

  const base = event.dataTransfer.getData(DATA_FIELD_LABEL).trim().replaceAll('.', '_') || 'field'
  // Assigning a root would overwrite any earlier edits to its children.
  const roots = new Set(rows.value.map(row => row.name.trim().split('.', 1)[0]))
  let name = base
  for (let suffix = 2; roots.has(name); suffix++) name = `${base}_${suffix}`
  append(name, value)
}

function update(i: number, patch: Partial<Assignment>) {
  model.value = rows.value.map((r, j) => (j === i ? { ...r, ...patch } : r))
}
</script>

<template>
  <div class="assignments flex flex-col items-start gap-2">
    <div
      v-for="(row, i) in rows"
      :key="keys[i]"
      class="relative flex w-full flex-col gap-1.5 rounded-md border border-dashed p-2"
      :class="{ 'opacity-50': moving === i }"
      @dragover.capture="rowDrag($event, i)"
      @drop.capture="rowDrag($event, i)"
      @dragleave="dragLeave"
    >
      <div
        v-if="destination === i && moving !== undefined && moving !== i"
        class="pointer-events-none absolute inset-x-0 h-0.5 rounded-full bg-primary"
        :class="moving > i ? '-top-1' : '-bottom-1'"
      />
      <div
        class="grid items-center gap-1.5"
        :class="!readonly && rows.length > 1 ? 'grid-cols-[auto_1fr_7rem_auto]' : 'grid-cols-[1fr_7rem_auto]'"
      >
        <ReorderHandle
          v-if="!readonly && rows.length > 1"
          :label="row.name || `field ${i + 1}`"
          @start="startMove($event, i)"
          @move="move(i, i + $event)"
        />
        <Input
          :model-value="row.name"
          placeholder="field.path"
          class="h-8 min-w-0"
          @update:model-value="update(i, { name: String($event) })"
        />
        <SimpleSelect
          :model-value="row.type ?? 'auto'"
          :options="TYPES"
          @update:model-value="update(i, { type: $event })"
        />
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="Remove field"
          @click="remove(i)"
        >
          <X />
        </Button>
      </div>
      <ExpressionModeField
        v-if="!readonly"
        :model-value="row.value"
        :node-id="nodeId"
        :run-id="runId"
        :input-id="`${nodeId}-assignment-${i}`"
        :label="row.name || `Assignment ${i + 1}`"
        placeholder="Value"
        @update:model-value="update(i, { value: String($event) })"
      />
      <template v-else>
        <Input
          :model-value="row.value"
          class="h-8 font-mono"
          readonly
        />
      </template>
    </div>
    <div
      v-if="!readonly"
      ref="target"
      class="flex w-full flex-wrap items-center justify-center gap-x-2 rounded-md border border-dashed p-2 text-sm"
      :class="dragging ? 'border-primary bg-primary/10 text-primary-text' : 'text-muted-foreground'"
      @dragover="dragOver"
      @dragleave="dragLeave"
      @drop="drop"
    >
      <span class="pointer-events-none">Drop an input field here</span>
      <Button
        variant="ghost"
        size="sm"
        class="text-primary-text"
        @click="append()"
      >
        <Plus /> Add field
      </Button>
    </div>
  </div>
</template>
