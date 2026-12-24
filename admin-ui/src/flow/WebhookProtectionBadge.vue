<script setup lang="ts">
import { ShieldAlert, ShieldCheck, ShieldX } from '@lucide/vue'
import { computed } from 'vue'

import { Badge } from '@/components/ui/badge'
import { WebhookProtection } from '@/gen/wormation/v1/flow_pb'

const props = defineProps<{ protection: WebhookProtection }>()
const state = computed(() => {
  switch (props.protection) {
    case WebhookProtection.OPEN: return { label: 'Open', icon: ShieldAlert, border: 'border-warning', color: 'text-warning' }
    case WebhookProtection.PROTECTED: return { label: 'Protected', icon: ShieldCheck, border: '', color: 'text-muted-foreground' }
    default: return { label: 'Unavailable', icon: ShieldX, border: 'border-destructive', color: 'text-destructive' }
  }
})
</script>

<template>
  <Badge
    variant="outline"
    :class="state.border"
  >
    <component
      :is="state.icon"
      :class="state.color"
      aria-hidden="true"
    />
    {{ state.label }}
  </Badge>
</template>
