<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { onUnmounted, ref, shallowRef, watch } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, runClient } from '@/api/client'
import StatusBadge from '@/components/StatusBadge.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from '@/components/ui/dialog'
import { useConfirm } from '@/composables/useConfirm'
import type { PreviewExecutionCleanupResponse } from '@/gen/wormation/v1/run_pb'
import { formatTime } from './runview'

const props = defineProps<{ flowId: string; disabled?: boolean }>()
const emit = defineEmits<{ deleted: [ids: string[]] }>()
const open = ref(false)
const deleting = ref(false)
const confirm = useConfirm()
const confirming = ref(false)
const preview = shallowRef<PreviewExecutionCleanupResponse>()
const error = ref('')
let request: AbortController | undefined

async function load() {
  request?.abort()
  const controller = new AbortController()
  request = controller
  preview.value = undefined
  error.value = ''
  try {
    const result = await runClient.previewExecutionCleanup({ flowId: props.flowId }, { signal: controller.signal })
    if (controller.signal.aborted) return
    if (result.review?.flowId !== props.flowId) throw new Error('Review unavailable.')
    preview.value = result
  } catch (cause) {
    if (controller.signal.aborted) return
    error.value = cause instanceof ConnectError && cause.code === Code.Unimplemented
      ? 'Upgrade the server to clean up executions.' : errorMessage(cause)
  }
}

function toggle(value: boolean) {
  if (deleting.value) return
  open.value = value
  if (value) void load()
  else request?.abort()
}

async function remove() {
  const result = preview.value
  const review = result?.review
  if (confirming.value || deleting.value || !open.value || !result || !review?.runs.length) return
  const count = review.runs.length
  confirming.value = true
  try {
    const accepted = await confirm({
      title: `Permanently delete ${count} execution ${count === 1 ? 'snapshot' : 'snapshots'}?`,
      message: `This overrides retention settings for “${result.name}”. The listed runs will lose their inputs, outputs, logs and retry options. This cannot be undone.`,
      confirmLabel: 'Delete permanently',
      destructive: true,
    })
    if (!accepted || request?.signal.aborted || !open.value || preview.value !== result || review.flowId !== props.flowId) return
    deleting.value = true
    const { deleted } = await runClient.cleanUpExecutions({ review, confirm: true, ignoreRetention: true })
    open.value = false
    toast.success(`Deleted ${deleted} execution ${deleted === 1 ? 'snapshot' : 'snapshots'}.`)
    emit('deleted', review.runs.map(run => run.id))
  } catch (cause) {
    preview.value = undefined
    error.value = errorMessage(cause)
  } finally {
    confirming.value = false
    deleting.value = false
  }
}

watch(() => props.flowId, () => {
  request?.abort()
  open.value = false
  preview.value = undefined
})
onUnmounted(() => request?.abort())
</script>

<template>
  <Dialog
    :open="open"
    @update:open="toggle"
  >
    <DialogTrigger as-child>
      <Button
        variant="outline"
        size="sm"
        :disabled="disabled || deleting"
      >
        Clean up executions
      </Button>
    </DialogTrigger>
    <DialogContent
      class="max-h-[90dvh] overflow-auto text-sm sm:max-w-xl"
      :show-close-button="!deleting"
    >
      <DialogHeader>
        <DialogTitle>Clean up executions</DialogTitle>
        <DialogDescription>
          Manual cleanup ignores retention settings and list filters. It includes recent completed runs.
          Active runs and statistics are kept.
        </DialogDescription>
      </DialogHeader>
      <p
        v-if="error"
        role="alert"
        class="text-destructive"
      >
        {{ error }}
      </p>
      <template v-else-if="preview?.review">
        <div class="space-y-1">
          <h3 class="break-words font-medium">
            {{ preview.name }}
          </h3>
          <p v-if="!preview.review.runs.length">
            No completed execution snapshots to delete.
          </p>
          <p v-else>
            Completed executions, oldest first.
            <template v-if="preview.more">
              Review the next batch separately.
            </template>
          </p>
        </div>
        <template v-if="preview.review.runs.length">
          <ul
            aria-label="Snapshots to delete"
            class="max-h-[38dvh] divide-y overflow-auto border-y"
            tabindex="0"
          >
            <li
              v-for="run in preview.review.runs"
              :key="run.id"
              class="flex flex-wrap items-center justify-between gap-x-2 gap-y-1 py-2 pe-2"
            >
              <time
                class="tabular-nums"
                :datetime="run.createdAt"
              >{{ formatTime(run.createdAt) }}</time>
              <StatusBadge :status="run.status" />
              <code class="basis-full break-all text-xs text-muted-foreground">{{ run.id }}</code>
            </li>
          </ul>
          <p>Deleting these snapshots permanently removes their inputs, outputs and logs. You won’t be able to inspect or retry them.</p>
        </template>
      </template>
      <p
        v-else
        role="status"
      >
        Checking completed executions…
      </p>
      <DialogFooter>
        <Button
          variant="outline"
          :disabled="deleting"
          @click="toggle(false)"
        >
          Cancel
        </Button>
        <Button
          v-if="error"
          @click="load"
        >
          Preview again
        </Button>
        <Button
          v-else-if="preview?.review?.runs.length"
          variant="destructive"
          :disabled="deleting || confirming"
          @click="remove"
        >
          {{ deleting ? 'Deleting…' : `Delete ${preview.review.runs.length} ${preview.review.runs.length === 1 ? 'snapshot' : 'snapshots'}` }}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
