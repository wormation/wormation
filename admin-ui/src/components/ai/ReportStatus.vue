<script setup lang="ts">
import type { AiReportPage } from '@/gen/wormation/v1/credential_pb'
import { Button } from '@/components/ui/button'
defineProps<{ loading: boolean; error: string; page?: AiReportPage }>()
defineEmits<{ retry: [] }>()
</script>
<template>
  <p
    v-if="loading"
    role="status"
    class="text-sm text-muted-foreground"
  >
    Loading AI report…
  </p>
  <p
    v-else-if="error"
    role="alert"
    class="text-sm text-destructive"
  >
    {{ error }} <Button
      variant="outline"
      size="sm"
      @click="$emit('retry')"
    >
      Retry
    </Button>
  </p>
  <p
    v-else-if="page?.unavailable || page?.partial"
    role="status"
    class="text-sm text-muted-foreground"
  >
    {{
      page.unavailable
        ? 'Usage details are unavailable for this period.'
        : 'Partial usage: some requests may be missing.'
    }}
    <template v-if="page.coverageStart">
      Detailed records begin {{ page.coverageStart }} UTC.
    </template>
    Monthly totals include all recorded tokens.
  </p>
</template>
