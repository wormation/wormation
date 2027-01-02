<script setup lang="ts">
import { computed } from 'vue'
import { encodeKvValue, kvText } from '@/lib/kvValue'

const props = defineProps<{ type: string; modelValue: unknown; inputId: string; readonly?: boolean }>()
const emit = defineEmits<{ 'update:modelValue': [value: string] }>()
const text = computed(() => kvText(props.modelValue))
// Native inputs erase incompatible drafts and truncate sub-millisecond precision.
const inputType = computed(() => {
  if (text.value && encodeKvValue(props.type, text.value) === undefined) return 'text'
  if (props.type === 'datetime') return /\.\d{4}/.test(text.value) ? 'text' : 'datetime-local'
  if (props.type === 'date' || props.type === 'number') return props.type
  return 'text'
})
function update(event: Event) {
  const control = event.target
  if (control instanceof HTMLInputElement || control instanceof HTMLTextAreaElement || control instanceof HTMLSelectElement) {
    // datetime-local drops zero seconds. The shared temporal validator requires them.
    const value = control.value
    emit('update:modelValue', props.type === 'datetime' && value.length === 16 && inputType.value === 'datetime-local' ? `${value}:00` : value)
  }
}
</script>

<template>
  <select
    v-if="type === 'boolean'"
    :id="inputId"
    :value="text"
    :disabled="readonly"
    class="w-full rounded-md border bg-background p-2 text-sm"
    @change="update"
  >
    <option
      v-if="text !== 'true' && text !== 'false'"
      :value="text"
      disabled
    >
      {{ text || 'Select a value' }}
    </option>
    <option value="false">
      False
    </option>
    <option value="true">
      True
    </option>
  </select>
  <textarea
    v-else-if="['array', 'object', 'auto'].includes(type) || text.includes('\n')"
    :id="inputId"
    :value="text"
    :disabled="readonly"
    :placeholder="type === 'array' ? '[]' : type === 'object' ? '{}' : 'JSON value or expression'"
    class="min-h-24 w-full rounded-md border bg-background p-2 font-mono text-sm"
    @input="update"
  />
  <input
    v-else
    :id="inputId"
    :type="inputType"
    :value="text"
    :disabled="readonly"
    :step="inputType === 'datetime-local' ? '0.001' : inputType === 'number' ? 'any' : undefined"
    class="h-9 w-full min-w-0 rounded-md border border-input bg-transparent px-3 text-sm focus-visible:ring-2 focus-visible:ring-ring"
    @input="update"
  >
</template>
