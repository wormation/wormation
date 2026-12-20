<script setup lang="ts">
import type { PluginUpgradeDiagnostic } from '@/gen/wormation/v1/flow_pb'

defineProps<{ diagnostic: PluginUpgradeDiagnostic }>()
</script>

<template>
  <div>
    <strong><slot>{{ diagnostic.nodeId }}</slot> · {{ diagnostic.status }}</strong>
    <p
      v-for="(line, index) in [...diagnostic.reasons, ...diagnostic.changes]"
      :key="index"
      class="pl-3"
    >
      {{ line }}
    </p>
  </div>
</template>
