<script setup lang="ts">
import { computed } from 'vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import type { SharedFilters } from './sharedSystems'

const props = defineProps<{ filters: SharedFilters, hiddenAi: number, single: number }>()
const emit = defineEmits<{ change: [query: Record<string, string | undefined>] }>()
const directions = [
  { value: '', label: 'Sources and destinations' },
  { value: 'source', label: 'Sources' },
  { value: 'destination', label: 'Destinations' },
]
const categories = [
  { value: '', label: 'All system types' },
  { value: 'database', label: 'Databases' },
  { value: 'files', label: 'File stores' },
  { value: 'broker', label: 'Message brokers' },
  { value: 'mail', label: 'Mail' },
  { value: 'api', label: 'APIs' },
  { value: 'plugin', label: 'Plugins' },
  { value: 'internal', label: 'Internal storage' },
  { value: 'server', label: 'Servers' },
  { value: 'ai', label: 'AI providers' },
]
const direction = computed({
  get: () => props.filters.direction,
  set: (value: string | undefined) => emit('change', { direction: value || undefined }),
})
const category = computed({
  get: () => props.filters.category,
  set: (value: string | undefined) => emit('change', { type: value || undefined }),
})
</script>

<template>
  <SimpleSelect
    v-model="direction"
    :options="directions"
    aria-label="Direction"
    class="w-auto!"
  />
  <SimpleSelect
    v-model="category"
    :options="categories"
    aria-label="System type"
    class="w-auto!"
  />
  <label
    v-if="category !== 'ai'"
    class="flex cursor-pointer items-center gap-2 text-sm"
  >
    <input
      type="checkbox"
      class="size-4 accent-primary"
      :checked="filters.ai"
      @change="emit('change', { ai: filters.ai ? undefined : '1' })"
    >
    AI providers{{ hiddenAi ? ` (${hiddenAi} hidden)` : '' }}
  </label>
  <label class="flex cursor-pointer items-center gap-2 text-sm">
    <input
      type="checkbox"
      class="size-4 accent-primary"
      :checked="filters.all"
      @change="emit('change', { all: filters.all ? undefined : '1' })"
    >
    Show all systems{{ !filters.all && single ? ` (${single} used by one flow)` : '' }}
  </label>
</template>
