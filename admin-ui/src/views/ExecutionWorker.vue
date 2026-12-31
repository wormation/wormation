<script setup lang="ts">
defineProps<{ workerId?: string }>()
</script>

<template>
  <bdi
    v-if="workerId?.trim()"
    class="wrap-anywhere"
  >{{ workerId }}</bdi>
  <template v-else>
    <span aria-hidden="true">—</span>
    <span class="sr-only">Worker unavailable</span>
  </template>
</template>
