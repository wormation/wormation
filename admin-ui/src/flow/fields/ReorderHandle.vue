<script setup lang="ts">
import { GripVertical } from '@lucide/vue'
import { nextTick } from 'vue'

defineProps<{ label: string }>()
const emit = defineEmits<{ start: [event: DragEvent]; move: [direction: -1 | 1] }>()

async function step(event: KeyboardEvent, direction: -1 | 1) {
  const handle = event.currentTarget
  emit('move', direction)
  // Moving a keyed DOM subtree can drop focus, especially when moving up.
  await nextTick()
  if (handle instanceof HTMLElement) handle.focus()
}
</script>

<template>
  <button
    type="button"
    draggable="true"
    class="cursor-grab rounded p-1 align-middle text-muted-foreground hover:bg-muted active:cursor-grabbing"
    :aria-label="`Reorder ${label}`"
    title="Drag to reorder or use the up and down arrow keys"
    @click.stop.prevent
    @dragstart.stop="emit('start', $event)"
    @keydown.up.stop.prevent="step($event, -1)"
    @keydown.down.stop.prevent="step($event, 1)"
  >
    <GripVertical class="pointer-events-none size-4" />
  </button>
</template>
