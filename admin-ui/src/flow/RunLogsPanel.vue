<script setup lang="ts">
import { ref, shallowRef, watch } from 'vue'
import { runClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import type { ListRunLogsResponse } from '@/gen/wormation/v1/run_pb'
import { formatTime } from './runview'

const props = defineProps<{
  runId?: string
  revision: string
  discarded?: boolean
  inspectable: ReadonlySet<string>
  upgradeable?: ReadonlySet<string>
  emptyMessage: string
}>()
const emit = defineEmits<{ inspect: [nodeId: string, itemIndex?: number]; upgrade: [nodeId: string] }>()
const level = ref('')
const cursor = ref('')
const retry = ref(0)
const page = shallowRef<ListRunLogsResponse>()
const failed = ref(false)
const loading = ref(false)
const expanded = ref(new Set<string>())

watch(() => props.discarded, () => { level.value = '' })
watch([() => props.runId, () => props.revision, () => props.discarded, level], () => {
  cursor.value = ''
  expanded.value.clear()
})
watch([() => props.runId, () => props.revision, () => props.discarded, level, cursor, retry], async ([runId], _, cleanup) => {
  page.value = undefined
  failed.value = false
  loading.value = !!runId
  if (!runId) return
  const controller = new AbortController()
  const { signal } = controller
  cleanup(() => controller.abort())
  try {
    const result = await runClient.listRunLogs({ runId, level: level.value, cursor: cursor.value }, { signal })
    if (!signal.aborted) page.value = result
  } catch {
    if (!signal.aborted) failed.value = true
  } finally {
    if (!signal.aborted) loading.value = false
  }
}, { immediate: true })

function toggle(id: string) {
  if (!expanded.value.delete(id)) expanded.value.add(id)
}
</script>

<template>
  <div class="px-3 text-sm md:px-5">
    <div
      v-if="runId"
      class="sticky top-0 z-10 flex flex-wrap items-center gap-2 bg-card py-1 text-xs"
    >
      <label class="flex items-center gap-2">
        Level
        <select
          v-model="level"
          :disabled="discarded"
          class="rounded-md border bg-background p-1 focus-visible:ring-2 focus-visible:ring-ring"
        >
          <option value="">All</option>
          <option value="debug">Debug</option>
          <option value="info">Info</option>
          <option value="warning">Warning</option>
          <option value="error">Error</option>
        </select>
      </label>
      <span
        v-if="discarded"
        class="text-muted-foreground"
      >The run’s data policy discarded messages and output. Only counts remain.</span>
      <Button
        v-if="cursor"
        variant="ghost"
        size="xs"
        @click="cursor = ''"
      >
        Newest
      </Button>
      <Button
        v-if="page?.nextCursor"
        variant="ghost"
        size="xs"
        @click="cursor = page.nextCursor"
      >
        Older entries
      </Button>
    </div>
    <p
      v-if="failed"
      role="alert"
      class="py-2"
    >
      Could not load logs.
      <Button
        size="xs"
        variant="outline"
        @click="retry++"
      >
        Retry
      </Button>
    </p>
    <p
      v-else-if="!page?.entries.length"
      role="status"
      class="py-2 text-muted-foreground"
    >
      {{ loading ? 'Loading logs…' : level ? 'No entries at this level.' : emptyMessage }}
    </p>
    <ol
      v-else
      class="divide-y"
    >
      <li
        v-for="entry in page.entries"
        :key="entry.nodeId"
        class="py-2"
      >
        <button
          type="button"
          class="flex w-full flex-wrap items-baseline gap-x-3 rounded-sm text-left enabled:hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring disabled:text-muted-foreground"
          :disabled="!inspectable.has(entry.nodeId) || discarded"
          :title="inspectable.has(entry.nodeId) ? 'Open node output' : 'Node is no longer on the canvas'"
          @click="emit('inspect', entry.nodeId)"
        >
          <span
            v-if="entry.summary?.level"
            class="text-xs font-medium capitalize"
            :class="{ 'text-destructive': entry.summary.level === 'error', 'text-warning': entry.summary.level === 'warning' }"
          >{{ entry.summary.level }}</span>
          <strong class="max-w-full truncate font-medium">{{ entry.name }}</strong>
          <span class="max-w-full truncate text-xs text-muted-foreground">{{ entry.nodeId }}</span>
          <span class="text-xs tabular-nums text-muted-foreground">
            {{ entry.summary ? `${entry.summary.matched} of ${entry.total} matched` : `${entry.total} ${entry.total === 1 ? 'item' : 'items'}` }}
            <template v-if="entry.summary?.unevaluated"> · {{ entry.summary.unevaluated }} unevaluated</template>
            <template v-if="entry.availability === 'unavailable'"> · Messages unavailable</template>
          </span>
          <time
            :datetime="entry.finishedAt"
            class="ml-auto text-xs tabular-nums text-muted-foreground"
          >{{ formatTime(entry.finishedAt) }}</time>
        </button>
        <div
          v-if="entry.availability === 'legacy' && !discarded"
          class="flex flex-wrap items-baseline gap-x-2 text-xs text-muted-foreground"
        >
          This run used an older Log version that shows only item counts.
          <Button
            v-if="upgradeable?.has(entry.nodeId)"
            variant="link"
            size="xs"
            class="px-0"
            @click="emit('upgrade', entry.nodeId)"
          >
            Preview upgrade to v3
          </Button>
        </div>
        <template v-if="entry.summary && !discarded">
          <p
            v-if="entry.summary.matched && !entry.summary.message && !entry.summary.examples.length"
            class="text-xs text-muted-foreground"
          >
            No message was configured for this run.
          </p>
          <p
            v-if="entry.summary.message"
            class="break-words whitespace-pre-wrap"
          >
            {{ entry.summary.message }}{{ entry.summary.truncated ? '… (truncated)' : '' }}
          </p>
          <div
            v-for="example in expanded.has(entry.nodeId) ? entry.summary.examples : entry.summary.examples.slice(0, 1)"
            :key="example.itemIndex"
            class="flex items-baseline gap-2 py-0.5"
          >
            <span class="w-12 shrink-0 text-right font-mono text-xs text-muted-foreground">#{{ example.itemIndex + 1 }}</span>
            <span class="min-w-0 flex-1 break-words whitespace-pre-wrap">{{ example.message }}{{ example.truncated ? '… (truncated)' : '' }}</span>
            <Button
              variant="ghost"
              size="xs"
              :disabled="!inspectable.has(entry.nodeId)"
              :aria-label="`Inspect item ${example.itemIndex + 1}`"
              @click="emit('inspect', entry.nodeId, example.itemIndex)"
            >
              Inspect item
            </Button>
          </div>
          <Button
            v-if="entry.summary.examples.length > 1"
            variant="ghost"
            size="xs"
            :aria-expanded="expanded.has(entry.nodeId)"
            @click="toggle(entry.nodeId)"
          >
            {{ expanded.has(entry.nodeId) ? 'Show less' : `Show ${entry.summary.examples.length - 1} more` }}
          </Button>
          <span
            v-if="entry.summary.examples.length && entry.summary.examples.length < entry.summary.matched"
            class="text-xs text-muted-foreground"
          >Showing {{ entry.summary.examples.length }} of {{ entry.summary.matched }} matches</span>
        </template>
      </li>
    </ol>
  </div>
</template>
