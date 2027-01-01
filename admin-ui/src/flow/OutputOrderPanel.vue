<script setup lang="ts">
import { ChevronDown, ChevronUp } from '@lucide/vue'
import { useEventListener } from '@vueuse/core'
import { computed, ref, watch } from 'vue'
import { Button } from '@/components/ui/button'
import ReorderHandle from './fields/ReorderHandle.vue'
import type { OutputOrder } from './outputOrder'

const props = defineProps<{ order: OutputOrder; readonly: boolean; parallel: boolean }>()
const emit = defineEmits<{ reorder: [order: OutputOrder, targets: string[]] }>()
const editable = computed(() => !props.readonly && !props.order.repeated)
const dragging = ref<number>()
const destination = ref<number>()
const announcement = ref('')

function clear() {
  dragging.value = destination.value = undefined
}
function cancel(event: KeyboardEvent) {
  if (dragging.value === undefined) return
  event.preventDefault()
  event.stopPropagation()
  clear()
}
useEventListener('dragend', clear)
watch([() => props.order, editable], clear, { flush: 'sync' })

function move(from: number, to: number) {
  const { rows } = props.order
  if (!editable.value || from === to || !rows[from] || !rows[to]) return
  const targets = rows.map(row => row.id)
  targets.splice(to, 0, ...targets.splice(from, 1))
  emit('reorder', props.order, targets)
}

function start(event: DragEvent, index: number) {
  if (!event.dataTransfer || !editable.value) return
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData('application/x-wormation-output', props.order.rows[index].id)
  dragging.value = index
}

function drop(index: number) {
  const from = dragging.value
  clear()
  if (from !== undefined) move(from, index)
}

watch(() => props.order.rows.map(row => row.id), (ids, previous) => {
  if (!props.order.repeated && ids.length === previous.length && ids.some((id, i) => id !== previous[i])) {
    announcement.value = props.order.rows.map((row, i) => `${i + 1}. ${row.label}`).join(', ')
  } else announcement.value = ''
})
</script>

<template>
  <section
    aria-label="Output Order"
    class="mt-4 space-y-2 border-t pt-3 text-sm"
    @keydown.esc="cancel"
  >
    <h3 class="font-medium">
      Output Order
    </h3>
    <p class="text-xs text-muted-foreground">
      <template v-if="order.repeated">
        Multiple connections lead to the same step. That step waits for all its inputs, so these branches cannot be ranked separately.
      </template>
      <template v-else-if="parallel">
        Independent branches may run in parallel. This priority applies when the run falls back to ordered execution.
      </template>
      <template v-else>
        1 goes first among branches that become ready together. Empty routes may be skipped.
      </template>
    </p>
    <ol class="divide-y rounded-md border">
      <li
        v-for="(row, index) in order.rows"
        :key="row.id"
        class="flex items-center gap-1 px-2 py-1.5"
        :class="dragging === index ? 'opacity-50' : destination === index && dragging !== undefined
          ? (index < dragging ? 'insert-before' : 'insert-after') : ''"
        @dragover.prevent.stop="dragging !== undefined && (destination = index)"
        @drop.prevent.stop="drop(index)"
      >
        <ReorderHandle
          v-if="editable"
          :label="row.label"
          @start="start($event, index)"
          @move="move(index, index + $event)"
        />
        <span
          v-if="!order.repeated"
          class="mr-1 min-w-5 rounded-full bg-primary px-1 text-center text-xs/5 font-semibold text-primary-foreground tabular-nums"
        >{{ index + 1 }}</span>
        <div class="min-w-0 flex-1 wrap-anywhere">
          {{ row.label }}
          <div
            v-if="row.ports.length || row.waits"
            class="text-xs text-muted-foreground"
          >
            {{ row.ports.join(' · ') }}
            <span v-if="row.waits">{{ row.ports.length ? ' · ' : '' }}Waits for other inputs</span>
          </div>
        </div>
        <template v-if="editable">
          <Button
            variant="ghost"
            size="icon-sm"
            :aria-label="`Move ${row.label} up`"
            :disabled="index === 0"
            @click="move(index, index - 1)"
          >
            <ChevronUp />
          </Button>
          <Button
            variant="ghost"
            size="icon-sm"
            :aria-label="`Move ${row.label} down`"
            :disabled="index === order.rows.length - 1"
            @click="move(index, index + 1)"
          >
            <ChevronDown />
          </Button>
        </template>
      </li>
    </ol>
    <span
      class="sr-only"
      aria-live="polite"
    >{{ announcement }}</span>
  </section>
</template>

<style scoped>
.insert-before { box-shadow: inset 0 2px var(--primary); }
.insert-after { box-shadow: inset 0 -2px var(--primary); }
</style>
