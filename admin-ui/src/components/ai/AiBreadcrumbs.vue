<script setup lang="ts">
import { ChevronRight } from '@lucide/vue'
import type { RouteLocationRaw } from 'vue-router'

defineProps<{ list: string; to: RouteLocationRaw; current: string; replace?: boolean }>()
</script>

<template>
  <nav
    :aria-label="`${list} breadcrumbs`"
    class="min-w-0 border-b px-3 py-1 md:px-5"
  >
    <ol class="flex min-h-7 min-w-0 items-center gap-1 text-sm text-muted-foreground">
      <li class="shrink-0">
        <RouterLink
          :to="to"
          :replace="replace"
          aria-current-value="false"
          class="rounded-sm px-1 hover:text-foreground hover:underline focus-visible:outline-2 focus-visible:outline-ring"
        >{{ list }}</RouterLink>
      </li>
      <li class="flex min-w-0 items-center gap-1">
        <ChevronRight
          aria-hidden="true"
          class="size-3.5 shrink-0"
        />
        <span
          aria-current="page"
          :title="current"
          class="truncate font-medium text-foreground"
        >{{ current }}</span>
      </li>
    </ol>
  </nav>
</template>
