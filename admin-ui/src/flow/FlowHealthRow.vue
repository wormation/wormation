<script setup lang="ts">
import { ArrowRight, CircleCheck, CircleX, PowerOff, TriangleAlert } from '@lucide/vue'
import { computed, ref } from 'vue'

import { Button } from '@/components/ui/button'
import FlowActivityBars from '@/flow/FlowActivityBars.vue'
import FlowHealthDetails from '@/flow/FlowHealthDetails.vue'
import { activityText, problemAction, problemText, relativeTime, triggerName } from '@/flow/health'
import { formatTime } from '@/flow/runview'
import { FlowHealthState, PublishedTriggerStatus, type FlowHealth, type FlowProblem } from '@/gen/wormation/v1/flow_pb'

const props = defineProps<{ flow: FlowHealth }>()
const details = ref(false)
const state = computed(() => {
  switch (props.flow.state) {
    case FlowHealthState.FAILING: return { label: 'Failing', icon: CircleX, color: 'text-destructive' }
    case FlowHealthState.WARNING: return { label: 'Warning', icon: TriangleAlert, color: 'text-warning' }
    case FlowHealthState.HEALTHY: return { label: 'Healthy', icon: CircleCheck, color: 'text-success' }
    default: return { label: 'Inactive', icon: PowerOff, color: 'text-muted-foreground' }
  }
})
const triggers = computed(() => props.flow.triggers.map((trigger) => {
  const name = triggerName(trigger.nodeType)
  const waiting = trigger.nextAt && trigger.status !== PublishedTriggerStatus.OVERDUE && Date.parse(trigger.nextAt) > Date.now()
  return waiting ? `${name}, next ${relativeTime(trigger.nextAt)}` : name
}).join(' · '))

function since(problem: FlowProblem) {
  if (!problem.at) return ''
  return problem.runId ? relativeTime(problem.at) : `last worked ${relativeTime(problem.at)}`
}
</script>

<template>
  <li class="py-3 text-sm">
    <div class="grid gap-x-4 gap-y-2 sm:grid-cols-[minmax(0,1fr)_12rem] sm:items-center">
      <div class="flex min-w-0 items-start gap-2">
        <component
          :is="state.icon"
          class="mt-0.5 size-4 shrink-0"
          :class="state.color"
          :aria-label="state.label"
          role="img"
        />
        <div class="min-w-0">
          <RouterLink
            :to="{ name: 'flow', params: { id: flow.id } }"
            class="font-medium break-words hover:underline"
          >
            {{ flow.name }}
          </RouterLink>
          <p class="text-muted-foreground">
            <template v-if="!flow.active && flow.state !== FlowHealthState.INACTIVE">
              Inactive, called by other flows ·
            </template>
            {{ triggers || 'No trigger' }}
            <span
              v-if="flow.lastStartAt"
              :title="formatTime(flow.lastStartAt)"
            > · last run {{ relativeTime(flow.lastStartAt) }}</span>
          </p>
        </div>
      </div>
      <div class="ps-6 sm:ps-0">
        <FlowActivityBars
          v-if="flow.state !== FlowHealthState.INACTIVE"
          :activity="flow.activity"
          class="h-7"
        />
        <p class="mt-1 text-xs text-muted-foreground tabular-nums">
          {{ activityText(flow.activity) }}
        </p>
      </div>
    </div>
    <ul
      v-if="flow.problems.length"
      :aria-label="`Problems in ${flow.name}`"
      class="mt-2 space-y-2 ps-6"
    >
      <li
        v-for="(problem, index) in flow.problems"
        :key="index"
        class="flex flex-wrap items-start justify-between gap-x-4 gap-y-2 rounded-md border-s-2 bg-muted/40 px-3 py-2"
        :class="problem.warning ? 'border-s-warning' : 'border-s-destructive'"
      >
        <div class="min-w-0 flex-1 basis-64">
          <p>
            {{ problemText(flow, problem) }}
            <span
              v-if="problem.at"
              class="whitespace-nowrap text-muted-foreground"
              :title="formatTime(problem.at)"
            >{{ since(problem) }}</span>
          </p>
          <p
            v-if="problem.message"
            class="mt-1 line-clamp-3 font-mono text-xs break-words text-muted-foreground"
            :title="problem.message"
          >
            {{ problem.message }}
          </p>
        </div>
        <Button
          size="sm"
          variant="outline"
          as-child
        >
          <RouterLink
            :to="problemAction(flow, problem).to"
            :aria-label="`${problemAction(flow, problem).label}: ${flow.name}`"
          >
            {{ problemAction(flow, problem).label }} <ArrowRight />
          </RouterLink>
        </Button>
      </li>
    </ul>
    <details
      class="mt-1 ps-6"
      @toggle="details = ($event.target as HTMLDetailsElement).open"
    >
      <summary
        class="w-fit cursor-pointer rounded-sm text-xs text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring"
        :aria-label="`Details of ${flow.name}`"
      >
        Details
      </summary>
      <div class="mt-2 space-y-2">
        <p class="text-muted-foreground">
          Published version {{ flow.version }}
        </p>
        <FlowHealthDetails
          v-if="details"
          :flow-id="flow.id"
        />
      </div>
    </details>
  </li>
</template>
