<script setup lang="ts">
import { ArrowLeft } from '@lucide/vue'
import { computed } from 'vue'
import { useRoute } from 'vue-router'

import { Button } from '@/components/ui/button'
import { useAuthStore } from '@/stores/auth'

defineProps<{ openWebhooks?: number; attention?: number; updates?: number }>()
const auth = useAuthStore()
const route = useRoute()
const tabs = computed(() => [
  ...(auth.operator ? [{ name: 'flow-health', label: 'Health' }] : []),
  { name: 'flow-webhooks', label: 'Webhooks' },
  { name: 'flow-schedules', label: 'Schedules' },
  { name: 'flow-updates', label: 'Node updates' },
  { name: 'data-flow-map', label: 'Data Flow Map' },
])
</script>

<template>
  <div class="h-full overflow-auto">
    <section class="space-y-5 p-5">
      <header class="flex flex-wrap items-center justify-between gap-4">
        <h1 class="text-2xl font-semibold">
          Flow overview
        </h1>
        <Button
          variant="outline"
          as-child
        >
          <RouterLink :to="{ name: 'flows' }">
            <ArrowLeft /> Flows
          </RouterLink>
        </Button>
      </header>
      <nav
        aria-label="Flow overview"
        class="flex flex-wrap gap-x-5 gap-y-1 border-b text-sm font-medium"
      >
        <RouterLink
          v-for="tab in tabs"
          :key="tab.name"
          :to="{ name: tab.name }"
          class="-mb-px rounded-sm border-b-2 px-1 py-2 focus-visible:outline-2 focus-visible:outline-ring"
          :class="route.name === tab.name ? 'border-primary' : 'border-transparent text-muted-foreground hover:text-foreground'"
        >
          {{ tab.label }}
          <span
            v-if="tab.name === 'flow-health' && attention"
            class="text-muted-foreground"
          >({{ attention }})</span>
          <span
            v-if="tab.name === 'flow-webhooks' && openWebhooks"
            class="text-muted-foreground"
          >({{ openWebhooks }} open)</span>
          <span
            v-if="tab.name === 'flow-updates' && updates"
            class="text-muted-foreground"
          >({{ updates }})</span>
        </RouterLink>
      </nav>
      <slot />
    </section>
  </div>
</template>
