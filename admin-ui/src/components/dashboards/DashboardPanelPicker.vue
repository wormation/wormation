<script setup lang="ts">
import { TextQuote } from '@lucide/vue'
import { chartTypes } from './chartTypes'
import { panelStarter, richTextPanel, type DashboardPanel } from '@/lib/dashboards'

const emit = defineEmits<{ select: [panel: DashboardPanel] }>()
</script>

<template>
  <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
    <button
      type="button"
      class="col-span-full flex items-center justify-center gap-3 rounded-lg border bg-card p-4 text-left transition-colors hover:border-primary hover:bg-accent"
      @click="emit('select', richTextPanel())"
    >
      <TextQuote class="size-6 shrink-0 text-primary-text" />
      <span>
        <span class="block text-sm font-medium">Rich Text</span>
        <span class="block text-xs text-muted-foreground">Explain a metric, add instructions or link to a runbook</span>
      </span>
    </button>
    <button
      v-for="starter in chartTypes"
      :key="starter.kind"
      type="button"
      class="flex flex-col items-center gap-2 rounded-lg border bg-card p-4 text-center transition-colors hover:border-primary hover:bg-accent"
      @click="emit('select', panelStarter(starter.kind))"
    >
      <component
        :is="starter.icon"
        class="size-6 text-primary-text"
      />
      <span class="text-sm font-medium">{{ 'title' in starter ? starter.title : starter.label }}</span>
      <span class="text-xs text-muted-foreground">{{ starter.description }}</span>
    </button>
  </div>
</template>
