<script setup lang="ts">
import { ArrowRight, CircleCheck, CircleX, PowerOff, TriangleAlert } from '@lucide/vue'
import { computed, ref } from 'vue'

import { Button } from '@/components/ui/button'
import FlowActivityBars from '@/flow/FlowActivityBars.vue'
import FlowHealthDetails from '@/flow/FlowHealthDetails.vue'
import { activityText, problemAction, problemText, relativeTime, triggerName } from '@/flow/health'
import { formatTime } from '@/flow/runview'
import { FlowHealthState, PublishedTriggerStatus, type FlowHealth, type FlowProblem } from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'

const props = defineProps<{ flow: FlowHealth }>()
const details = ref(false)
const auth = useAuthStore()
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
  <li class="py-4 text-sm">
    <div class="grid gap-x-6 gap-y-2 sm:grid-cols-[minmax(0,1fr)_14rem] lg:grid-cols-[minmax(0,1fr)_9rem_18rem]">
      <div class="flex min-w-0 items-start gap-3">
        <component
          :is="state.icon"
          class="mt-1 size-4 shrink-0"
          :class="state.color"
          :aria-label="state.label"
          role="img"
        />
        <div class="min-w-0">
          <RouterLink
            :to="{ name: 'flow', params: { id: flow.id } }"
            class="text-[0.9375rem] leading-6 font-semibold break-words hover:underline"
          >
            {{ flow.name }}
          </RouterLink>
          <p class="text-muted-foreground">
            <template v-if="!flow.active && flow.state !== FlowHealthState.INACTIVE">
              Inactive, called by other flows ·
            </template>
            {{ triggers || 'No trigger' }}
          </p>
        </div>
      </div>
      <p class="ps-7 leading-6 text-muted-foreground sm:col-start-1 sm:row-start-2 lg:col-start-2 lg:row-start-1 lg:ps-0">
        <span
          v-if="flow.lastStartAt"
          :title="formatTime(flow.lastStartAt)"
        >Ran {{ relativeTime(flow.lastStartAt) }}</span>
      </p>
      <div class="ps-7 sm:col-start-2 sm:row-span-2 sm:row-start-1 sm:ps-0 lg:col-start-3 lg:row-span-1">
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
      class="mt-3 space-y-2 sm:ps-7"
    >
      <li
        v-for="(problem, index) in flow.problems"
        :key="index"
        class="flex flex-wrap items-start justify-between gap-x-4 gap-y-2 rounded-md bg-muted/50 px-3 py-2.5"
      >
        <TriangleAlert
          class="mt-0.5 size-4 shrink-0"
          :class="problem.warning ? 'text-warning' : 'text-destructive'"
          aria-hidden="true"
        />
        <div class="min-w-0 flex-1 basis-56">
          <p class="max-w-prose">
            <span class="font-medium">{{ problemText(flow, problem) }}</span>
            {{ ' ' }}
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
      class="mt-2 ps-7"
      @toggle="details = ($event.target as HTMLDetailsElement).open"
    >
      <summary
        class="w-fit cursor-pointer rounded-sm text-xs text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring"
        :aria-label="`Details of ${flow.name}`"
      >
        Details
      </summary>
      <div class="mt-2 space-y-2">
        <p class="flex flex-wrap gap-x-4 text-muted-foreground">
          Published version {{ flow.version }}
          <RouterLink
            v-if="auth.operator"
            :to="{ name: 'executions', query: { flow: flow.id } }"
            class="text-primary-text hover:underline"
          >
            Show executions
          </RouterLink>
        </p>
        <FlowHealthDetails
          v-if="details"
          :flow-id="flow.id"
        />
      </div>
    </details>
  </li>
</template>
