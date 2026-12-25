<script setup lang="ts">
import { formatBytes } from '@/lib/bytes'

defineProps<{ bytes?: bigint }>()
</script>

<template>
  <span title="Compiled code on the server that answered this request. Memory in use can differ.">{{ bytes === undefined ? 'Not loaded' : `Compiled size: ${formatBytes(bytes)}` }}</span>
</template>
