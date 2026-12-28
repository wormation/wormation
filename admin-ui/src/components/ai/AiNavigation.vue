<script setup lang="ts">
import { BookOpen, Boxes, ChartColumn, LayoutDashboard, Server } from '@lucide/vue'

const tabs = [
  { to: '/ai', label: 'Overview', icon: LayoutDashboard },
  { to: '/ai/skills', label: 'Skills', icon: BookOpen },
  { to: '/ai/mcp-servers', label: 'MCP servers', icon: Server },
  { to: '/ai/used-models', label: 'Used Models', icon: Boxes },
  { to: '/ai/usage', label: 'Usage', icon: ChartColumn },
]
</script>
<template>
  <nav
    aria-label="AI"
    class="flex flex-wrap gap-x-5 gap-y-2 border-b text-sm"
  >
    <RouterLink
      v-for="tab in tabs"
      :key="tab.to"
      :to="tab.to"
      class="inline-flex items-center gap-2 border-b-2 border-transparent pb-2 text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring"
      exact-active-class="border-primary! text-foreground!"
    >
      <component
        :is="tab.icon"
        class="size-4"
        aria-hidden="true"
      />
      {{ tab.label }}
    </RouterLink>
  </nav>
</template>
