<script setup lang="ts">
import { Input } from '@/components/ui/input'
import type { Config } from '../schema'

const props = defineProps<{ config: Config; readonly?: boolean }>()
defineEmits<{ change: [patch: Config] }>()
const limits = [
  { key: 'maxSteps', label: 'Maximum model steps', fallback: 10, min: 1, max: 25 },
  { key: 'maxTokens', label: 'Maximum tokens per item', fallback: 16384, min: 128, max: 128000 },
  { key: 'maxSeconds', label: 'Maximum seconds per item', fallback: 120, min: 1, max: 900 },
]
function effective({key,min,max,fallback}: typeof limits[number]) {
  const value = props.config[key]
  return typeof value === 'number' ? Math.min(max,Math.max(min,value)) : fallback
}
</script>
<template>
  <details class="space-y-3 text-sm">
    <summary class="cursor-pointer">
      Limits · {{ effective(limits[0]) }} steps · {{ effective(limits[1]) }} tokens · {{ effective(limits[2]) }} s
    </summary>
    <label
      v-for="l in limits"
      :key="l.key"
      class="block"
    >{{ l.label }}
      <Input
        type="number"
        :model-value="String(config[l.key] ?? '')"
        :disabled="readonly"
        :min="l.min"
        :max="l.max"
        :placeholder="String(l.fallback)"
        @update:model-value="v => $emit('change', { [l.key]: v === '' ? undefined : Number(v) })"
      />
    </label>
  </details>
</template>
