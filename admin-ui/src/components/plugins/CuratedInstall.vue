<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { errorMessage, pluginClient } from '@/api/client'
import PluginProgress from '@/components/PluginProgress.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { usePluginRetry } from '@/composables/usePluginRetry'
import { CuratedSelectionSchema, PluginFetchPhase, type CuratedPlugin, type PluginVersion } from '@/gen/wormation/v1/plugin_pb'
import { existingInstallation, pollPlugin, type PluginJob } from '@/lib/pluginFetch'

// Installs the queue in order: credential providers first, then the plugin.
// New versions stay disabled, so nothing gets access before the approval step.
const props = defineProps<{ queue: CuratedPlugin[]; generation: bigint }>()
const emit = defineEmits<{ existing: [job: PluginJob]; installed: [plugins: PluginVersion[]]; close: []; refresh: [] }>()
const index = ref(0)
const phase = ref<'Queue' | 'Download' | 'Validate' | 'Review' | 'Install'>('Queue')
const log = ref<string[]>([])
const error = ref('')
const { retry, delay } = usePluginRetry()
const sourceChange = ref('')
const done: PluginVersion[] = []
const controller = new AbortController()
const plugin = computed(() => props.queue[index.value])
const target = computed(() => props.queue.at(-1))
const running = computed(() => !error.value && !sourceChange.value)

async function install(previewId: string, acceptSourceChange: boolean) {
  phase.value = 'Install'
  const response = await pluginClient.installPlugin({ previewId, acceptSourceChange }, { signal: controller.signal })
  if (response.plugin) done.push(response.plugin)
  index.value++
}
async function run() {
  if (retry.value) return
  error.value = ''
  try {
    while (plugin.value) {
      phase.value = 'Queue'
      log.value = []
      const { id, data } = await pollPlugin({ case: 'curated', value: create(CuratedSelectionSchema, {
        package: plugin.value.package, generation: props.generation,
      }) }, 0, false, controller.signal, () => !controller.signal.aborted, job => {
        log.value = job.validationLog
        delay(job.retrySeconds)
        phase.value = job.phase === PluginFetchPhase.VALIDATING ? 'Validate'
          : job.phase === PluginFetchPhase.DOWNLOADING ? 'Download' : 'Queue'
      })
      if (existingInstallation(data)) {
        emit('existing', { id, data })
        return
      }
      if (data.sourceChange) {
        phase.value = 'Review'
        sourceChange.value = id
        return
      }
      await install(id, false)
    }
    emit('installed', done)
  } catch (failure) {
    if (!controller.signal.aborted) error.value = errorMessage(failure)
  }
}
async function acceptSource() {
  const id = sourceChange.value
  sourceChange.value = ''
  try {
    await install(id, true)
  } catch (failure) {
    if (!controller.signal.aborted) error.value = errorMessage(failure)
    return
  }
  await run()
}
function close() {
  controller.abort()
  if (done.length) emit('installed', done)
  else emit('close')
}
onMounted(run)
onUnmounted(() => controller.abort())
</script>

<template>
  <Dialog
    :open="true"
    @update:open="value => { if (!value && phase !== 'Install') close() }"
  >
    <DialogContent class="sm:max-w-xl">
      <DialogHeader>
        <DialogTitle>Installing {{ target?.name }}</DialogTitle>
        <DialogDescription>
          Wormation checks that the download is the release the team tested. You approve its access in the next step.
        </DialogDescription>
      </DialogHeader>
      <p
        v-if="queue.length > 1"
        class="text-sm"
      >
        Step {{ Math.min(index + 1, queue.length) }} of {{ queue.length }}.
        {{ target?.name }} needs {{ queue.slice(0, -1).map(item => item.name).join(', ') }} for its accounts.
      </p>
      <PluginProgress
        v-if="running && plugin"
        :name="`${plugin.name} ${plugin.tag}`"
        :stage="phase"
      />
      <div
        v-if="sourceChange && plugin"
        class="space-y-3 rounded-lg border border-warning/50 bg-warning/10 p-4 text-sm"
      >
        <p>
          Another version of <strong>{{ plugin.package }}</strong> came from a different source. This one comes from
          <strong>{{ plugin.repository }}</strong>. Installed versions stay unchanged.
        </p>
      </div>
      <p
        v-if="error"
        role="alert"
        class="rounded-lg border border-destructive/30 p-3 text-sm text-destructive"
      >
        {{ error }}
      </p>
      <details
        v-if="log.length"
        class="text-xs text-muted-foreground"
        :open="!!error"
      >
        <summary class="cursor-pointer">
          Validation log
        </summary>
        <ol class="mt-2 max-h-40 overflow-y-auto rounded-md bg-zinc-950 p-3 font-mono text-zinc-200">
          <li
            v-for="(line, i) in log"
            :key="i"
            class="whitespace-pre-wrap [overflow-wrap:anywhere]"
          >
            {{ line }}
          </li>
        </ol>
      </details>
      <DialogFooter>
        <Button
          variant="outline"
          :disabled="phase === 'Install' && running"
          @click="close"
        >
          Cancel
        </Button>
        <Button
          v-if="sourceChange"
          @click="acceptSource"
        >
          Install from this source
        </Button>
        <template v-if="error">
          <Button
            v-if="error.includes('has changed')"
            @click="emit('refresh')"
          >
            Refresh list
          </Button>
          <Button
            v-else
            :disabled="retry > 0"
            @click="run"
          >
            {{ retry ? `Retry in ${retry}s` : 'Try again' }}
          </Button>
        </template>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
