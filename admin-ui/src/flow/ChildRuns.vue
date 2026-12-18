<script setup lang="ts">
import { ref, watch } from 'vue'

import { errorMessage, runClient } from '@/api/client'
import ItemPager from '@/components/ItemPager.vue'
import StatusBadge from '@/components/StatusBadge.vue'
import type { Run } from '@/gen/wormation/v1/run_pb'
import { duration } from './runview'

const props = defineProps<{ runId: string; nodeId: string; version: string; batches?: boolean; active?: boolean; iteration?: boolean; stopReason?: string }>()
const refresh = ref(0)
const pageSize = 10
const offset = ref(0)
const total = ref(0)
const children = ref<Run[]>([])
const error = ref('')

watch(() => [props.runId, props.nodeId], () => {
  offset.value = 0
  total.value = 0
  children.value = []
})

watch([() => props.runId, () => props.nodeId, () => props.version, offset, refresh], async (_, __, invalidate) => {
  const controller = new AbortController()
  let timer: ReturnType<typeof setTimeout> | undefined
  invalidate(() => { controller.abort(); clearTimeout(timer) })
  try {
    const result = await runClient.listChildRuns({
      runId: props.runId, nodeId: props.nodeId, limit: pageSize, offset: offset.value,
    }, { signal: controller.signal })
    if (controller.signal.aborted) return
    children.value = result.runs
    total.value = Number(result.total)
    if (props.batches && props.active) timer = setTimeout(() => refresh.value++, 1500)
    error.value = ''
  } catch (failure) {
    if (!controller.signal.aborted) error.value = errorMessage(failure)
  }
}, { immediate: true })
</script>

<template>
  <section class="mx-4 mt-2 space-y-1 rounded-md border p-2 text-xs">
    <h3 class="font-semibold">
      {{ iteration ? `Iterations: ${total}` : batches ? `Batches started: ${total}` : 'Child runs' }}
    </h3>
    <p v-if="iteration && stopReason">
      {{ stopReason }}
    </p>
    <p
      v-if="error"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <p
      v-else-if="!children.length"
      class="text-muted-foreground"
    >
      No child runs recorded.
    </p>
    <ul v-else>
      <li
        v-for="(child, index) in children"
        :key="child.id"
        class="my-1 flex items-center justify-between gap-2"
      >
        <RouterLink
          :to="{ name: 'flow', params: { id: child.flowId }, query: { run: child.id } }"
          class="text-primary-text hover:underline"
        >{{ batches ? `${iteration ? 'Iteration' : 'Batch'} ${offset + index + 1}` : `Open ${child.id.slice(0, 8)}` }}</RouterLink>
        <span>{{ duration(child.startedAt, child.finishedAt) }}</span>
        <StatusBadge :status="child.status" />
      </li>
    </ul>
    <ItemPager
      v-if="total > pageSize"
      v-model:first="offset"
      :rows="pageSize"
      :total="total"
    />
  </section>
</template>
