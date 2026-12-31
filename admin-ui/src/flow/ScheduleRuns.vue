<script setup lang="ts">
import { ArrowUpRight } from '@lucide/vue'
import { ref, shallowRef, watch } from 'vue'
import { errorMessage, flowClient } from '@/api/client'
import StatusBadge from '@/components/StatusBadge.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import type { ListSchedulesResponse } from '@/gen/wormation/v1/flow_pb'
import { formatDuration } from './runview'
import { outcomeLabel, type Clock, type Entry } from './schedules'

const props = defineProps<{ entry: Entry; clock: Clock; outcome: string }>()
defineEmits<{ close: [] }>()
const page = shallowRef<ListSchedulesResponse>()
const cursors = ref([''])
const failuresOnly = ref(false)
function toggleFailures() {
  cursors.value = ['']
  failuresOnly.value = !failuresOnly.value
}
const retry = ref(0)
const error = ref('')
watch([() => cursors.value.at(-1), retry, failuresOnly], async ([cursor], _, cleanup) => {
  const { row, bucket } = props.entry
  const controller = new AbortController()
  cleanup(() => controller.abort())
  page.value = undefined
  error.value = ''
  try {
    const data = await flowClient.listSchedules({
      activity: 'runs', outcome: failuresOnly.value ? 'failed' : props.outcome, flowId: row.flowId, nodeId: row.nodeId,
      from: bucket.firstAt, to: bucket.until, timezone: props.clock.timeZone, granularity: 'month', cursor,
    }, { signal: controller.signal })
    if (!controller.signal.aborted) page.value = data
  } catch (e) {
    if (!controller.signal.aborted) error.value = errorMessage(e)
  }
}, { immediate: true })
</script>

<template>
  <Dialog
    open
    @update:open="open => { if (!open) $emit('close') }"
  >
    <DialogContent class="max-h-[90vh] overflow-auto wrap-anywhere">
      <DialogHeader>
        <DialogTitle>{{ entry.row.nodeName || entry.row.nodeId || 'Unknown trigger' }}</DialogTitle>
        <DialogDescription>{{ entry.row.flowName }} · {{ outcomeLabel(entry.bucket) }}</DialogDescription>
      </DialogHeader>
      <Button
        v-if="entry.bucket.outcomes.failed && entry.bucket.outcomes.failed < entry.bucket.count"
        size="sm"
        variant="outline"
        class="justify-self-start"
        :aria-pressed="failuresOnly"
        @click="toggleFailures"
      >
        {{ failuresOnly ? 'Show all runs' : 'Failures only' }}
      </Button>
      <p
        v-if="error"
        role="alert"
      >
        {{ error }} <Button
          size="sm"
          @click="retry++"
        >
          Retry
        </Button>
      </p>
      <p
        v-else-if="!page"
        role="status"
      >
        Loading runs…
      </p>
      <p v-else-if="!page.executions.length">
        These runs are no longer available. Refresh the schedule view.
      </p>
      <div
        v-else
        class="max-h-[55vh] divide-y overflow-auto"
      >
        <RouterLink
          v-for="run in page.executions"
          :key="run.id"
          :to="{ name: 'flow', params: { id: entry.row.flowId }, query: { run: run.id } }"
          class="flex flex-wrap items-center gap-2 rounded px-2 py-3 text-sm hover:bg-accent"
        >
          <span class="mr-auto font-medium tabular-nums">{{ clock.full(Date.parse(run.createdAt)) }}</span>
          <StatusBadge :status="run.status" />
          <span v-if="run.elapsedSeconds !== undefined">{{ formatDuration(Math.round(run.elapsedSeconds * 1000)) }}</span>
          <span class="w-full text-xs text-muted-foreground">{{ run.nodeName || entry.row.nodeId }} · {{ run.id }}</span>
          <span class="inline-flex items-center gap-1 text-xs font-medium">Open execution <ArrowUpRight class="size-3" /></span>
        </RouterLink>
      </div>
      <div
        v-if="cursors.length > 1 || page?.nextCursor"
        class="flex gap-2"
      >
        <Button
          size="sm"
          variant="outline"
          :disabled="cursors.length < 2"
          @click="cursors.pop()"
        >
          Newer runs
        </Button>
        <Button
          size="sm"
          variant="outline"
          :disabled="!page?.nextCursor"
          @click="page && cursors.push(page.nextCursor)"
        >
          Older runs
        </Button>
      </div>
    </DialogContent>
  </Dialog>
</template>
