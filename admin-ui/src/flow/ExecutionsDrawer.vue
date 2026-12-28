<script setup lang="ts">
import { Copy, RefreshCw, RotateCcw, Trash2 } from '@lucide/vue'
import { ref, watch } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, runClient } from '@/api/client'
import ItemPager from '@/components/ItemPager.vue'
import StatusBadge from '@/components/StatusBadge.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from '@/components/ui/sheet'
import { Switch } from '@/components/ui/switch'
import { useConfirm } from '@/composables/useConfirm'
import { RetryFrom, type Run } from '@/gen/wormation/v1/run_pb'

import { dataPolicyLabel } from './dataPolicy'
import ExecutionCleanup from './ExecutionCleanup.vue'
import { duration, formatTime } from './runview'

const props = defineProps<{
  flowId: string
  currentRunId?: string
  debuggedRunId?: string
  canDebug?: boolean
  canCleanUp?: boolean
}>()
const visible = defineModel<boolean>('visible', { required: true })
const emit = defineEmits<{ open: [runId: string]; copy: [runId: string]; deleted: [runId: string] }>()
const confirm = useConfirm()

const PAGE = 20
const runs = ref<Run[]>([])
const total = ref(0)
const offset = ref(0)
const error = ref('')
const loading = ref(false)
const deleting = ref(false)
const retryRun = ref<Run>()
const showRetry = ref(false)
const useSaved = ref(false)
const retrying = ref(false)
const retryError = ref('')

function openRetry(run: Run) {
  retryRun.value = run
  useSaved.value = false
  retryError.value = ''
  showRetry.value = true
}

async function retry(from: RetryFrom) {
  if (!retryRun.value || retrying.value) return
  retrying.value = true
  retryError.value = ''
  try {
    const { runId } = await runClient.retryRun({ runId: retryRun.value.id, from, useSavedDefinition: useSaved.value })
    showRetry.value = false
    emit('open', runId)
  } catch (error) {
    retryError.value = errorMessage(error)
  } finally {
    retrying.value = false
  }
}

async function load() {
  if (loading.value) return
  loading.value = true
  error.value = ''
  try {
    const pageAt = (offset: number) => runClient.listRuns({ flowId: props.flowId, limit: PAGE, offset })
    let res = await pageAt(offset.value)
    if (res.runs.length === 0 && offset.value > 0) {
      offset.value = Math.max(0, Math.floor((Number(res.total) - 1) / PAGE) * PAGE)
      res = await pageAt(offset.value)
    }
    runs.value = res.runs
    total.value = Number(res.total)
  } catch (err) {
    error.value = errorMessage(err)
  } finally {
    loading.value = false
  }
}

function page(first: number) {
  if (loading.value || deleting.value) return
  offset.value = first
  void load()
}

async function deleteExecution(run: Run) {
  if (deleting.value || !run.finishedAt) return
  deleting.value = true
  try {
    const accepted = await confirm({
      title: 'Delete this execution?',
      message: `The execution from ${formatTime(run.createdAt)} and its node data will be permanently deleted.`,
      confirmLabel: 'Delete execution',
      destructive: true,
    })
    if (!accepted) return
    await runClient.deleteRun({ runId: run.id })
    emit('deleted', run.id)
    toast.success('Execution deleted')
    await load()
  } catch (err) {
    error.value = errorMessage(err)
  } finally {
    deleting.value = false
  }
}

function cleaned(ids: string[]) {
  for (const id of ids) emit('deleted', id)
  page(0)
}

watch(visible, (open) => open && void load())
</script>

<template>
  <Sheet v-model:open="visible">
    <SheetContent class="w-[400px] gap-0 sm:max-w-[400px]">
      <SheetHeader>
        <SheetTitle>Executions</SheetTitle>
        <SheetDescription>Newest first. Open a run to inspect it, or copy it to the canvas to debug it.</SheetDescription>
      </SheetHeader>
      <div class="flex flex-col gap-2 overflow-auto px-4 pb-4">
        <div class="flex items-center justify-between">
          <Button
            as-child
            variant="link"
            size="sm"
            class="px-0"
          >
            <RouterLink :to="{ name: 'executions', query: { flow: flowId } }">
              Open in overview
            </RouterLink>
          </Button>
          <Button
            variant="ghost"
            size="sm"
            :disabled="loading || deleting"
            @click="load"
          >
            <RefreshCw :class="{ 'animate-spin': loading }" /> Refresh
          </Button>
        </div>
        <ExecutionCleanup
          v-if="canCleanUp"
          :flow-id="flowId"
          :disabled="loading || deleting || retrying"
          @deleted="cleaned"
        />
        <p
          v-if="error"
          class="text-sm text-destructive"
        >
          {{ error }}
        </p>
        <p
          v-if="!loading && runs.length === 0"
          class="text-sm text-muted-foreground"
        >
          No executions yet.
        </p>
        <div
          v-for="r in runs"
          :key="r.id"
          class="flex items-start gap-1 rounded-lg border p-1.5 hover:border-primary"
          :class="{ 'border-primary': r.id === currentRunId || r.id === debuggedRunId }"
        >
          <button
            type="button"
            class="grid min-w-0 flex-1 cursor-pointer grid-cols-[auto_1fr] items-center gap-x-2.5 gap-y-1 rounded-md p-1 text-left focus-visible:ring-2 focus-visible:ring-ring"
            :disabled="deleting"
            @click="emit('open', r.id)"
          >
            <StatusBadge :status="r.status" />
            <span class="text-sm">{{ formatTime(r.createdAt) }}</span>
            <span class="col-span-2 text-xs text-muted-foreground">
              {{ r.trigger }}<template v-if="r.draft"> · unsaved version</template>
              <template v-if="r.retryOf"> · retry</template>
              <template v-if="r.historicalSource"> · recorded data</template>
              <template v-if="r.id === debuggedRunId"> · debugging now</template>
              <template v-if="r.breakpoint"> · paused at breakpoint</template>
              <template v-if="r.finishedAt"> · {{ duration(r.startedAt || r.createdAt, r.finishedAt) }}</template>
            </span>
            <span
              v-if="dataPolicyLabel(r.dataPolicy)"
              class="col-span-2 text-xs text-muted-foreground"
            >{{ r.dataDiscarded ? 'Data discarded' : dataPolicyLabel(r.dataPolicy) }}</span>
            <span
              v-if="r.error"
              class="col-span-2 truncate text-xs text-destructive"
            >{{ r.error }}</span>
          </button>
          <Button
            v-if="canDebug && r.finishedAt"
            :title="r.dataDiscarded ? 'This execution discarded its data' : 'Copy to canvas'"
            :aria-label="`Copy to canvas, ${formatTime(r.createdAt)}`"
            variant="ghost"
            size="icon-sm"
            :disabled="r.dataDiscarded || loading || deleting || retrying"
            @click="emit('copy', r.id)"
          >
            <Copy />
          </Button>
          <Button
            v-if="r.status === 'failed' && !r.historicalSource"
            title="Retry execution"
            variant="ghost"
            size="icon-sm"
            aria-label="Retry execution"
            :disabled="loading || deleting || retrying"
            @click="openRetry(r)"
          >
            <RotateCcw />
          </Button>
          <Button
            v-if="r.finishedAt"
            title="Delete execution"
            variant="ghost"
            size="icon-sm"
            aria-label="Delete execution"
            :disabled="loading || deleting"
            class="text-destructive"
            @click="deleteExecution(r)"
          >
            <Trash2 />
          </Button>
        </div>
        <ItemPager
          v-if="total > PAGE"
          :first="offset"
          :rows="PAGE"
          :total="total"
          @update:first="page"
        />
      </div>
    </SheetContent>
  </Sheet>

  <Dialog v-model:open="showRetry">
    <DialogContent>
      <DialogHeader>
        <DialogTitle>Retry execution</DialogTitle>
        <DialogDescription>Start a new run with the original input. Resuming reuses the already completed node outputs.</DialogDescription>
      </DialogHeader>
      <label class="flex items-center gap-2 text-sm">
        <Switch v-model="useSaved" /> Use current saved definition
      </label>
      <p
        v-if="retryError"
        class="text-sm text-destructive"
      >
        {{ retryError }}
      </p>
      <DialogFooter>
        <Button
          variant="outline"
          :disabled="retrying"
          @click="retry(RetryFrom.START)"
        >
          Retry from start
        </Button>
        <Button
          :disabled="retrying || retryRun?.dataDiscarded"
          @click="retry(RetryFrom.FAILED_NODE)"
        >
          Retry from failed node
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
