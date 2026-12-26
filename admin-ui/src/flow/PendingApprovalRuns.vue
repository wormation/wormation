<script setup lang="ts">
import { ref, shallowRef, watch } from 'vue'
import { errorMessage, runClient } from '@/api/client'
import type { ListPendingApprovalRunsResponse } from '@/gen/wormation/v1/run_pb'
import { Button } from '@/components/ui/button'
import { formatTime } from './runview'

const props = defineProps<{ flowId: string }>()
const show = ref(false)
const offset = ref(0)
const page = shallowRef<ListPendingApprovalRunsResponse>()
const failure = ref('')
watch([show, offset, () => props.flowId], async ([open, start, id], _, cleanup) => {
  page.value = undefined
  failure.value = ''
  if (!open) return
  const controller = new AbortController()
  cleanup(() => controller.abort())
  try {
    const result = await runClient.listPendingApprovalRuns({ flowId: id, offset: start }, { signal: controller.signal })
    if (!controller.signal.aborted) page.value = result
  } catch (error) {
    if (!controller.signal.aborted) failure.value = errorMessage(error)
  }
})
</script>
<template>
  <Button
    size="sm"
    variant="link"
    :aria-expanded="show"
    @click="show = !show"
  >
    Executions awaiting approval
  </Button>
  <p
    v-if="failure"
    role="alert"
  >
    {{ failure }}
  </p>
  <div
    v-if="show && page"
    class="grid gap-1"
  >
    <p v-if="!page.runs.length">
      No pending executions on this page.
    </p>
    <RouterLink
      v-for="r in page.runs"
      :key="r.runId"
      target="_blank"
      rel="noopener"
      class="underline"
      :to="{ name: 'flow', params: { id: flowId }, query: { run: r.runId } }"
    >
      {{ r.flowVersion ? `v${r.flowVersion}` : 'Unknown revision' }} · {{ r.runId }} · {{ formatTime(r.expiresAt) }}
    </RouterLink>
    <div>
      <Button
        v-if="offset"
        size="sm"
        variant="outline"
        @click="offset -= 30"
      >
        Previous
      </Button>
      <Button
        v-if="page.nextOffset !== undefined"
        size="sm"
        variant="outline"
        @click="offset = page.nextOffset ?? 0"
      >
        Next
      </Button>
    </div>
  </div>
</template>
