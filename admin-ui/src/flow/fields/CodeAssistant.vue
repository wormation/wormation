<script setup lang="ts">
import { clone } from '@bufbuild/protobuf'
import { computed, inject, onBeforeUnmount, ref, watch } from 'vue'

import { assistantClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { AssistantPurpose } from '@/gen/wormation/v1/assistant_pb'
import { FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { expressionDraft } from '../assistant'
import type { DataField } from '../dataMapping'
import type { CodeMode } from './codeScope'

const props = defineProps<{
  nodeId: string; source: string; mode: CodeMode; fields: readonly DataField[]
  /** The error of the last test of this script. */
  error?: string
}>()
const emit = defineEmits<{ use: [source: string] }>()
const draft = inject(expressionDraft, undefined)
const actions = [
  { name: 'Write', hint: 'For example, group items by customer', task: 'Change or write the script as requested. Keep unrelated parts.' },
  { name: 'Explain', hint: 'Optional question', task: 'Explain what the script does. Do not change it.' },
  { name: 'Fix', hint: 'Optional details about the problem', task: 'Find and fix problems in the script. Keep its intent.' },
] as const
const action = ref<typeof actions[number]>(actions[0])
const prompt = ref('')
const shareFields = ref(true)
const message = ref('')
const failure = ref('')
const suggestion = ref('')
const busy = ref(false)
const fieldNames = computed(() => {
  let text = ''
  for (const { path, type } of props.fields) {
    const next = `${text && ', '}${path.replace(/^\./, '')} (${type})`
    if (text.length + next.length > 1500) break
    text += next
  }
  return text
})
const ready = computed(() => action.value.name !== 'Write' || !!prompt.value.trim())
let request: AbortController | undefined

function reset() {
  request?.abort()
  busy.value = false
  suggestion.value = ''
  message.value = ''
  failure.value = ''
}
watch([() => props.source, () => props.mode, () => props.nodeId, action, () => draft?.value], reset)
onBeforeUnmount(reset)

/** The draft with the script as edited here, which may not be applied yet. */
function currentDraft() {
  if (!draft?.value) return
  const flow = clone(FlowSchema, draft.value())
  const node = flow.nodes.find(({ id }) => id === props.nodeId)
  if (!node) return
  const config: unknown = JSON.parse(node.configJson || '{}')
  node.configJson = JSON.stringify({
    ...(typeof config === 'object' ? config : {}), source: props.source, ...(props.mode === 'dynamic' ? {} : { mode: props.mode }),
  })
  return flow
}

async function ask() {
  if (busy.value || !ready.value) return
  reset()
  const { signal } = request = new AbortController()
  busy.value = true
  const { name, task } = action.value
  try {
    const flow = currentDraft()
    if (!flow) throw new Error('This node is no longer in the draft.')
    const text = [
      task, prompt.value.trim(),
      shareFields.value && fieldNames.value && `Input item fields: ${fieldNames.value}`,
      name === 'Fix' && props.error && `Error of the last test: ${props.error.slice(0, 1000)}`,
    ].filter(Boolean).join('\n')
    for await (const event of assistantClient.chat({
      draft: flow, purpose: AssistantPurpose.CODE, nodeId: props.nodeId, prompt: text,
    }, { signal, timeoutMs: 90000 })) {
      if (signal.aborted) return
      if (event.status === 'failed') throw new Error(event.message || 'The assistant could not finish this request.')
      if (event.status !== 'succeeded') continue
      message.value = event.message
      if (name !== 'Explain') suggestion.value = event.code.trim()
      if (!message.value && !suggestion.value) throw new Error('The assistant returned no answer.')
      return
    }
    throw new Error('The assistant stopped before answering. Try again.')
  } catch (error) {
    if (!signal.aborted) failure.value = errorMessage(error)
  } finally {
    if (!signal.aborted) busy.value = false
  }
}
</script>

<template>
  <section
    aria-label="AI Assistant"
    class="min-w-0 space-y-2 rounded-md border p-3 text-xs"
  >
    <p v-if="!draft">
      The Flow assistant is unavailable. Ask a tenant admin to enable it and choose a model in Settings.
    </p>
    <template v-else>
      <div class="flex gap-1">
        <Button
          v-for="item in actions"
          :key="item.name"
          type="button"
          size="sm"
          :variant="item === action ? 'outline' : 'ghost'"
          :aria-pressed="item === action"
          @click="action = item"
        >
          {{ item.name }}
        </Button>
      </div>
      <Textarea
        v-model="prompt"
        aria-label="Request to the AI Assistant"
        :placeholder="action.hint"
        maxlength="4000"
        rows="2"
      />
      <label
        v-if="fieldNames"
        class="flex items-start gap-2"
      >
        <input
          v-model="shareFields"
          type="checkbox"
          class="mt-0.5"
        >
        <span class="max-h-16 min-w-0 overflow-auto text-muted-foreground wrap-anywhere">Share input field names: {{ fieldNames }}</span>
      </label>
      <p class="text-muted-foreground">
        Sends this script and your request to the model, never item values.
        <template v-if="action.name === 'Fix' && error">
          Includes the error of your last test.
        </template>
      </p>
      <Button
        v-if="busy"
        type="button"
        size="sm"
        variant="outline"
        @click="reset"
      >
        Stop
      </Button>
      <Button
        v-else
        type="button"
        size="sm"
        :disabled="!ready"
        @click="ask"
      >
        Ask
      </Button>
      <p
        role="status"
        class="wrap-anywhere whitespace-pre-wrap"
        :class="{ 'text-destructive': failure }"
      >
        {{ busy ? 'Waiting for the assistant…' : failure || message }}
      </p>
      <template v-if="suggestion">
        <pre
          tabindex="0"
          role="region"
          aria-label="Suggested script"
          class="max-h-64 overflow-auto rounded-md border bg-muted p-2 whitespace-pre-wrap wrap-anywhere"
        >{{ suggestion }}</pre>
        <div class="flex gap-2">
          <Button
            type="button"
            size="sm"
            @click="emit('use', suggestion)"
          >
            Use script
          </Button>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            @click="reset"
          >
            Discard
          </Button>
        </div>
      </template>
    </template>
  </section>
</template>
