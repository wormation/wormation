<script setup lang="ts">
import { computed, ref, useId, watch } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, runClient } from '@/api/client'
import JsonTextarea from '@/components/JsonTextarea.vue'
import SimpleSelect, { type Option } from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import type { TriggerSample } from '@/gen/wormation/v1/flow_pb'

import { dragDataField } from './dataMapping'
import { formatTime } from './runview'
import type { SampleAction, SampleTrigger, TriggerMappingField } from './triggerSamples'

const props = defineProps<{
  flowId: string
  trigger: SampleTrigger
  fields: TriggerMappingField[]
  sample?: TriggerSample
  webhookPath: string
  busy: boolean
  error: string
  editing: boolean
}>()
const example = defineModel<string>('example', { required: true })
const emit = defineEmits<{
  insert: [path: string]
  prepare: [action: SampleAction]
  clear: []
  edit: []
}>()
const headingId = useId()
const exampleId = useId()
const sourceNames: Record<string, string> = {
  example: 'Example values', captured: 'Captured values', retained: 'Retained execution data',
}
const statusMessages: Record<string, string> = {
  pending: 'Waiting for one event…',
  empty: 'The source returned no eligible event.',
  expired: 'This sample expired. Select another one.',
  unavailable: 'The original input and recorded output are unavailable.',
  oversized: 'This event exceeds the 256 KiB sample limit.',
  source_error: 'Could not read the configured source. Check the trigger configuration and credentials.',
  timed_out: 'The source did not respond in time.',
}
const captureLabel = computed(() => ({
  'trigger.rss': 'Fetch latest entry',
  'trigger.file': 'Read recent file metadata',
  'trigger.imap': 'Read recent message metadata',
  'trigger.kafka': 'Read recent record',
  'trigger.mqtt': 'Listen for one message',
  'trigger.rabbitmq': 'Fetch one message',
  'trigger.sse': 'Capture one event',
}[props.trigger.kind] ?? 'Capture for mapping'))
const chooseRetained = ref(false)
const runs = ref<Option[]>([])
const runId = ref<string>()
const runsError = ref('')
const loadingRuns = ref(false)
const nextOffset = ref(0)
const hasMore = ref(false)
const PAGE = 50

watch(() => props.trigger.id, () => {
  chooseRetained.value = false
  runs.value = []
  runId.value = undefined
})
watch(chooseRetained, (open, _, invalidate) => {
  if (!open) return
  const controller = new AbortController()
  invalidate(() => {
    controller.abort()
    loadingRuns.value = false
  })
  nextOffset.value = 0
  runs.value = []
  runId.value = undefined
  void readRuns(controller.signal)
})

async function readRuns(signal?: AbortSignal) {
  const flow = props.flowId
  const trigger = props.trigger.id
  const current = () => props.flowId === flow && props.trigger.id === trigger && !signal?.aborted
  loadingRuns.value = true
  runsError.value = ''
  try {
    const result = await runClient.listRuns({ flowId: flow, offset: nextOffset.value, limit: PAGE }, { signal })
    if (!current()) return
    runs.value.push(...result.runs.filter((run) => run.triggerNodeId === trigger && run.finishedAt && !run.dataDiscarded
      && ['github_issues', 'strava_activity', 'callback'].includes(run.trigger))
      .map((run) => ({ value: run.id, label: `${formatTime(run.createdAt)} (${run.status})` })))
    nextOffset.value += result.runs.length
    hasMore.value = result.runs.length === PAGE
  } catch (failure) {
    if (current()) runsError.value = errorMessage(failure)
  } finally {
    if (current()) loadingRuns.value = false
  }
}

async function copyWebhook() {
  try {
    await navigator.clipboard.writeText(new URL(props.webhookPath, location.origin).href)
    toast.success('Capture URL copied')
  } catch (failure) {
    toast.error(errorMessage(failure))
  }
}
</script>

<template>
  <section
    :aria-labelledby="headingId"
    class="mb-3 space-y-2 border-b pb-3 text-xs"
  >
    <h3
      :id="headingId"
      class="font-semibold"
    >
      Trigger input
    </h3>
    <p class="font-medium">
      {{ trigger.label }}
    </p>
    <p
      v-if="trigger.contract.hint"
      class="text-muted-foreground"
    >
      {{ trigger.contract.hint }}
    </p>
    <p
      v-if="trigger.pinned"
      class="text-muted-foreground"
    >
      Unpin this trigger to load a sample.
    </p>

    <p class="text-muted-foreground">
      Declared fields<span v-if="sample?.status === 'ready'"> · {{ sourceNames[sample.source] }}</span>
      <span v-if="editing"> · Draft example values</span>
    </p>
    <ul
      v-if="fields.length"
      class="max-h-60 overflow-auto rounded-md border p-1"
    >
      <li
        v-for="field in fields"
        :key="field.path"
      >
        <button
          type="button"
          draggable="true"
          class="flex w-full cursor-grab flex-col rounded-sm px-1 py-1 text-left hover:bg-muted"
          :style="{ paddingInlineStart: `${4 + field.depth * 8}px` }"
          :title="[field.path, field.description].filter(Boolean).join('\n')"
          @dragstart="dragDataField($event, field)"
          @click="emit('insert', field.path)"
        >
          <span class="max-w-full break-all font-mono">{{ field.label }}
            <span class="font-sans text-muted-foreground">{{ field.type }}<template v-if="!field.declared"> · Sample field</template></span>
          </span>
          <span
            v-if="field.preview !== undefined"
            class="max-w-full break-all text-muted-foreground"
          >{{ field.preview }}</span>
        </button>
      </li>
    </ul>
    <p
      v-else
      class="text-muted-foreground"
    >
      Add an example to discover its fields.
    </p>
    <div
      v-if="sample"
      role="status"
      class="space-y-1"
    >
      <p v-if="sample.status === 'ready'">
        {{ sourceNames[sample.source] }} · <time :datetime="sample.capturedAt">{{ formatTime(sample.capturedAt) }}</time>
      </p>
      <p v-else>
        {{ statusMessages[sample.status] ?? sample.status }}
      </p>
      <p
        v-if="sample.status === 'ready' && !sample.originalInput"
        class="text-muted-foreground"
      >
        Only recorded trigger output is retained. Inspect it here or use recorded output from Executions; it cannot be loaded as original trigger input.
      </p>
    </div>
    <div
      v-if="webhookPath"
      class="space-y-1"
    >
      <code class="block select-all break-all rounded bg-muted p-1">{{ webhookPath }}</code>
      <Button
        size="xs"
        variant="outline"
        @click="copyWebhook"
      >
        Copy capture URL
      </Button>
      <p class="text-muted-foreground">
        Send one request with the configured method and authentication. This URL does not run the workflow.
      </p>
    </div>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <div class="flex flex-wrap gap-1">
      <Button
        size="xs"
        variant="outline"
        :disabled="busy"
        @click="emit('prepare', { case: 'generateExample', value: true })"
      >
        {{ sample ? 'Replace with generated example' : 'Generate example' }}
      </Button>
      <Button
        size="xs"
        variant="outline"
        :disabled="busy"
        @click="emit('edit')"
      >
        {{ sample ? 'Edit as example' : 'Paste example' }}
      </Button>
      <Button
        v-if="trigger.contract.capture === 'webhook' || trigger.contract.capture === 'source'"
        size="xs"
        variant="outline"
        :disabled="busy"
        @click="emit('prepare', { case: 'capture', value: true })"
      >
        {{ trigger.contract.capture === 'webhook' ? 'Capture one request' : captureLabel }}
      </Button>
      <Button
        v-if="trigger.contract.capture === 'retained'"
        size="xs"
        variant="outline"
        :disabled="busy"
        :aria-expanded="chooseRetained"
        @click="chooseRetained = !chooseRetained"
      >
        Choose retained execution
      </Button>
      <Button
        v-if="sample || editing || error"
        size="xs"
        variant="ghost"
        @click="emit('clear')"
      >
        {{ sample?.status === 'pending' ? 'Cancel capture' : 'Clear' }}
      </Button>
    </div>
    <div
      v-if="editing"
      class="space-y-1"
    >
      <label :for="exampleId">Example JSON</label>
      <JsonTextarea
        :id="exampleId"
        v-model="example"
      />
      <Button
        size="xs"
        variant="outline"
        :disabled="busy"
        @click="emit('prepare', { case: 'exampleJson', value: example })"
      >
        Use example
      </Button>
    </div>
    <div
      v-if="chooseRetained"
      class="space-y-1"
    >
      <SimpleSelect
        v-if="runs.length"
        v-model="runId"
        :options="runs"
        aria-label="Retained execution"
      />
      <p
        v-if="!runs.length && !loadingRuns && !runsError"
        class="text-muted-foreground"
      >
        No eligible execution on this page.
      </p>
      <p
        v-if="runsError"
        role="alert"
        class="text-destructive"
      >
        {{ runsError }}
      </p>
      <Button
        v-if="hasMore || runsError"
        size="xs"
        variant="outline"
        :disabled="loadingRuns"
        @click="readRuns()"
      >
        {{ runsError ? 'Retry' : 'Find older executions' }}
      </Button>
      <Button
        v-if="runId"
        size="xs"
        variant="outline"
        :disabled="busy"
        @click="emit('prepare', { case: 'retainedRunId', value: runId })"
      >
        Use retained event
      </Button>
    </div>
  </section>
</template>
