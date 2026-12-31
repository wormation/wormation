<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'
import { errorMessage, flowClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { useAuthStore } from '@/stores/auth'
import { clock, countLabel, recurrence, stateLabel, type Clock, type Selection } from './schedules'

const props = defineProps<{ selection: Selection; display: Clock }>()
defineEmits<{ close: [] }>()
const auth = useAuthStore()
const row = computed(() => props.selection.row)
const bucket = computed(() => props.selection.bucket)
const zone = computed(() => clock(row.value.timezone || 'UTC'))
const at = ref(bucket.value?.firstAt)
const from = ref(bucket.value?.firstAt)
const starts = shallowRef<string[]>([])
const next = ref('')
const error = ref('')
const loading = ref(false)
const retry = ref(0)
watch([from, retry], async (_, __, cleanup) => {
  if (!from.value || !bucket.value || bucket.value.count < 2) return
  const controller = new AbortController()
  cleanup(() => controller.abort())
  loading.value = true
  error.value = ''
  try {
    const page = await flowClient.listSchedules({
      flowId: row.value.flowId, nodeId: row.value.nodeId, granularity: 'exact',
      from: from.value, to: bucket.value.until, timezone: props.display.timeZone,
    }, { signal: controller.signal })
    if (controller.signal.aborted) return
    const detail = page.schedules[0]
    if (!detail || detail.version !== row.value.version || !detail.starts.length) {
      error.value = 'These starts are no longer available. Close and refresh the view.'
      return
    }
    starts.value = detail.starts.map(b => b.firstAt)
    next.value = detail.nextFrom
    at.value = starts.value[0]
  } catch (e) {
    if (!controller.signal.aborted) error.value = errorMessage(e)
  } finally {
    if (!controller.signal.aborted) loading.value = false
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
        <DialogTitle>{{ row.nodeName || row.nodeId }}</DialogTitle>
        <DialogDescription>{{ row.flowName }} · Published v{{ row.version }} · {{ row.nodeId }}</DialogDescription>
      </DialogHeader>
      <div class="space-y-2 text-sm">
        <p class="font-semibold">
          {{ stateLabel(row) }}
        </p>
        <p v-if="row.state === 'unavailable'">
          The rule or its behavior version could not be read.
        </p>
        <p v-if="row.state === 'unregistered'">
          The scheduler has no registration for this trigger.
        </p>
        <p v-if="row.state === 'overdue'">
          The registered time is more than five minutes past due.
        </p>
        <template v-if="row.expression">
          <p>{{ recurrence(row) }}</p>
          <p>Cron: <code class="rounded bg-muted px-1.5 py-1">{{ row.expression }}</code></p>
          <p>{{ row.inherited ? 'Published flow default' : 'Node override' }}: {{ row.timezone }}</p>
          <p>Missed runs: {{ row.missed === 'skip' ? 'Skip' : 'Catch up once' }}</p>
          <p>Next due: {{ row.nextFireAt ? zone.full(Date.parse(row.nextFireAt)) : '—' }}</p>
        </template>
        <div
          v-if="bucket && at"
          class="space-y-1 border-t pt-3"
        >
          <p class="font-medium">
            {{ bucket.count > 1 ? `${countLabel(bucket.count)} projected starts` : 'Projected start' }}
          </p>
          <p>{{ display.timeZone }}: {{ display.full(Date.parse(at)) }}</p>
          <p v-if="display.timeZone !== row.timezone">
            {{ row.timezone }}: {{ zone.full(Date.parse(at)) }}
          </p>
          <p v-if="loading">
            Loading starts…
          </p>
          <div
            v-else-if="error"
            role="alert"
          >
            {{ error }} <Button
              size="sm"
              variant="outline"
              @click="retry++"
            >
              Retry
            </Button>
          </div>
          <template v-else-if="starts.length">
            <div class="max-h-40 overflow-auto">
              <button
                v-for="start in starts"
                :key="start"
                class="block w-full rounded p-1 text-left tabular-nums hover:bg-accent aria-pressed:bg-secondary"
                :aria-pressed="at === start"
                @click="at = start"
              >
                {{ display.full(Date.parse(start)) }}
              </button>
            </div>
            <Button
              v-if="next"
              size="sm"
              variant="outline"
              @click="from = next"
            >
              Next starts
            </Button>
          </template>
        </div>
        <p
          v-if="row.version !== row.draftVersion"
          class="text-muted-foreground"
        >
          The editor opens draft v{{ row.draftVersion }}. {{ row.inDraft ? 'Its settings may differ.' : 'The trigger is absent from this draft.' }}
        </p>
      </div>
      <div class="flex flex-wrap gap-2">
        <Button
          as-child
          size="sm"
        >
          <RouterLink :to="{ name: 'flow', params: { id: row.flowId }, query: row.inDraft ? { focusNode: row.nodeId } : {} }">
            {{ row.inDraft ? 'Open node' : 'Open flow' }}
          </RouterLink>
        </Button>
        <Button
          v-if="auth.operator"
          as-child
          size="sm"
          variant="outline"
        >
          <RouterLink :to="{ name: 'executions', query: { flow: row.flowId, source: 'cron' } }">Schedule executions for this flow</RouterLink>
        </Button>
      </div>
    </DialogContent>
  </Dialog>
</template>
