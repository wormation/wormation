<script setup lang="ts">
import { computed } from 'vue'

import { activityText } from '@/flow/health'
import type { FlowHealthActivity } from '@/gen/wormation/v1/flow_pb'

// One bar per hour. The scale is relative to the busiest hour of this chart.
const props = defineProps<{ activity?: FlowHealthActivity }>()
const hours = computed(() => {
  const succeeded = props.activity?.succeeded ?? []
  const failed = props.activity?.failed ?? []
  const max = Math.max(1, ...succeeded.map((count, hour) => count + (failed[hour] ?? 0)))
  return Array.from({ length: 24 }, (_, hour) => {
    const good = succeeded[hour] ?? 0
    const bad = failed[hour] ?? 0
    const ago = 23 - hour
    const time = ago ? `${ago}–${ago + 1} h ago` : 'Last hour'
    return {
      good: good / max * 100,
      bad: bad / max * 100,
      title: `${time}: ${good + bad ? `${good} succeeded, ${bad} failed` : 'no executions'}`,
    }
  })
})
</script>

<template>
  <div
    role="img"
    :aria-label="`Executions per hour: ${activityText(activity)}`"
    class="flex items-stretch gap-0.5 border-b"
  >
    <div
      v-for="(hour, index) in hours"
      :key="index"
      :title="hour.title"
      class="flex min-w-0 flex-1 flex-col justify-end gap-px hover:bg-muted"
    >
      <div
        v-if="hour.bad"
        class="min-h-0.75 rounded-t-xs bg-destructive"
        :style="{ height: `${hour.bad}%` }"
      />
      <div
        v-if="hour.good"
        class="min-h-0.5 bg-muted-foreground/40"
        :class="{ 'rounded-t-xs': !hour.bad }"
        :style="{ height: `${hour.good}%` }"
      />
    </div>
  </div>
</template>
