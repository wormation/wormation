<script setup lang="ts">
import { computed, type AriaAttributes } from 'vue'

import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select'

export type Option = { value: string; label: string; disabled?: boolean }

defineOptions({ inheritAttrs: false })
const props = defineProps<{
  options: Option[]
  placeholder?: string
  id?: string
  size?: 'sm' | 'default'
  disabled?: boolean
  ariaRequired?: AriaAttributes['aria-required']
}>()
const model = defineModel<string | undefined>()
const selected = computed(() => props.options.find(({ value }) => value === model.value))
// Reka reserves "" for clearing. Prefix the entire option set when a plugin
// declares an empty choice so every wire value (even ":") round-trips.
const encodeEmpty = computed(() => props.options.some(o => o.value === ''))
function selection(value: string) {
  return encodeEmpty.value ? `:${value}` : value
}
function choose(value: unknown) {
  if (typeof value === 'string') model.value = encodeEmpty.value ? value.slice(1) : value
  else if (value == null) model.value = undefined
}
</script>

<template>
  <Select
    :model-value="model === undefined ? undefined : selection(model)"
    :disabled="disabled"
    :required="ariaRequired === true || ariaRequired === 'true'"
    @update:model-value="choose"
  >
    <SelectTrigger
      v-bind="$attrs"
      :id="id"
      :size="size ?? 'sm'"
      class="w-full min-w-0"
    >
      <SelectValue
        v-if="$slots.selected && selected"
        :placeholder="placeholder ?? 'Select…'"
      >
        <slot
          name="selected"
          :option="selected"
        />
      </SelectValue>
      <SelectValue
        v-else
        class="min-w-0 truncate"
        :placeholder="placeholder ?? 'Select…'"
      />
    </SelectTrigger>
    <SelectContent>
      <SelectItem
        v-for="o in options"
        :key="o.value"
        :value="selection(o.value)"
        :disabled="o.disabled"
      >
        <slot
          name="option"
          :option="o"
        >
          {{ o.label }}
        </slot>
      </SelectItem>
    </SelectContent>
  </Select>
</template>
