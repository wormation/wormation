<script setup lang="ts">
import { ChevronLeft, ChevronRight } from '@lucide/vue'
import { computed } from 'vue'

import { Button } from '@/components/ui/button'

const props = defineProps<{ first: number; rows: number; total: number }>()
const emit = defineEmits<{ 'update:first': [number] }>()
const last = computed(() => Math.min(props.first + props.rows, props.total))
</script>

<template>
  <div class="flex items-center justify-center gap-2 text-sm text-muted-foreground">
    <Button
      type="button"
      variant="ghost"
      size="icon-sm"
      aria-label="Previous page"
      :disabled="first === 0"
      @click="emit('update:first', Math.max(0, first - rows))"
    >
      <ChevronLeft />
    </Button>
    <span>{{ first + 1 }}–{{ last }} of {{ total }}</span>
    <Button
      type="button"
      variant="ghost"
      size="icon-sm"
      aria-label="Next page"
      :disabled="last >= total"
      @click="emit('update:first', first + rows)"
    >
      <ChevronRight />
    </Button>
  </div>
</template>
