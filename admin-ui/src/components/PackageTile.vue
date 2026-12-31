<script setup lang="ts">
import ResourceIcon from '@/components/ResourceIcon.vue'
import { packageColor } from '@/lib/packageIdentity'

defineProps<{ packageName: string; icon?: string }>()
</script>

<template>
  <span
    aria-hidden="true"
    class="tile grid size-11 shrink-0 place-items-center rounded-lg text-xl"
    :style="{ '--package-color': packageColor(packageName) }"
  >
    <ResourceIcon
      :icon="icon"
      fallback="package"
      class="size-5.5"
    />
  </span>
</template>

<style scoped>
.tile {
  color: color-mix(in oklab, var(--package-color) 70%, var(--foreground));
  background-color: color-mix(in oklab, var(--package-color) 16%, var(--background));
  box-shadow: inset 0 0 0 1px color-mix(in oklab, var(--package-color) 30%, transparent);
}
</style>
