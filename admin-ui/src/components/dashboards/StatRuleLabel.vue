<script setup lang="ts">
import { Input } from '@/components/ui/input'
import type { StatLabel } from '@/lib/dashboards'

const rule = defineModel<StatLabel>({ required: true })
</script>

<template>
  <Input
    :model-value="rule.label"
    aria-label="Display label"
    placeholder="Label"
    maxlength="128"
    @update:model-value="rule = { ...rule, label: String($event) }"
  />
  <select
    v-model="rule.color"
    aria-label="Indicator color"
    class="rounded-md border bg-background px-1 text-xs"
  >
    <option :value="undefined">
      No color
    </option>
    <option
      v-for="color in ['green', 'orange', 'red', 'grey']"
      :key="color"
      :value="color"
    >
      {{ color }}
    </option>
  </select>
</template>
