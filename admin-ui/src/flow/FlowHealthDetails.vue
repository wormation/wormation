<script setup lang="ts">
import { onUnmounted, ref, shallowRef } from 'vue'

import { errorMessage, flowClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { dependencyLabels, relationLabels, triggerLabels, triggerName } from '@/flow/health'
import { formatTime } from '@/flow/runview'
import type { PublishedFleetFact } from '@/gen/wormation/v1/flow_pb'

const props = defineProps<{ flowId: string }>()
const facts = shallowRef<PublishedFleetFact[]>([])
const next = ref<number | undefined>(0)
const loading = ref(false)
const error = ref('')
const controller = new AbortController()
onUnmounted(() => controller.abort())

async function load() {
  loading.value = true
  error.value = ''
  try {
    const { flows: [flow] } = await flowClient.listPublishedFleet(
      { flowId: props.flowId, detailOffset: next.value },
      { signal: controller.signal },
    )
    facts.value = [...facts.value, ...flow?.facts ?? []]
    next.value = flow?.nextDetailOffset
  } catch (cause) {
    if (!controller.signal.aborted) error.value = errorMessage(cause)
  } finally {
    loading.value = false
  }
}
void load()
</script>

<template>
  <div class="space-y-2">
    <ul
      v-if="facts.length"
      class="divide-y rounded-md border"
    >
      <li
        v-for="({ detail }, index) in facts"
        :key="index"
        class="flex flex-wrap items-start gap-x-4 gap-y-1 px-3 py-2"
      >
        <template v-if="detail.case === 'trigger'">
          <span class="w-24 shrink-0 text-muted-foreground">Trigger</span>
          <span>{{ triggerName(detail.value.nodeType) }} “{{ detail.value.nodeName || detail.value.nodeId }}”</span>
          <span class="font-medium">{{ triggerLabels[detail.value.status] ?? 'Unknown' }}</span>
          <span
            v-if="detail.value.lastAttemptAt"
            class="text-muted-foreground"
          >Last checked {{ formatTime(detail.value.lastAttemptAt) }}</span>
          <span
            v-if="detail.value.nextAt"
            class="text-muted-foreground"
          >Next {{ formatTime(detail.value.nextAt) }}</span>
        </template>
        <template v-else-if="detail.case === 'dependency'">
          <span class="w-24 shrink-0 text-muted-foreground">Dependency</span>
          <span>{{ relationLabels[detail.value.relation] ?? 'Flow reference' }}<template v-if="detail.value.nodeId"> ({{ detail.value.nodeId }})</template></span>
          <span v-if="detail.value.targetName || detail.value.targetId">{{ detail.value.targetName || detail.value.targetId }}</span>
          <span class="font-medium">{{ dependencyLabels[detail.value.status] ?? 'Unknown' }}</span>
        </template>
        <template v-else-if="detail.case === 'model'">
          <span class="w-24 shrink-0 text-muted-foreground">Model</span>
          <span>{{ detail.value.nodeType }} ({{ detail.value.nodeId }})</span>
          <span class="font-medium">{{ detail.value.model || 'Provider default' }}</span>
        </template>
        <template v-else-if="detail.case === 'nodeType'">
          <span class="w-24 shrink-0 text-muted-foreground">{{ detail.value.integration ? 'Integration' : 'Node type' }}</span>
          <span>{{ detail.value.nodeType }}</span>
          <span class="text-muted-foreground">× {{ detail.value.count }}</span>
        </template>
      </li>
    </ul>
    <p
      v-if="loading"
      role="status"
      class="text-muted-foreground"
    >
      Loading details…
    </p>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <Button
      v-if="!loading && next !== undefined"
      size="sm"
      variant="outline"
      @click="load"
    >
      {{ error ? 'Try again' : 'More details' }}
    </Button>
  </div>
</template>
