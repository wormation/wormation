<script setup lang="ts">
import { computed, inject, onBeforeUnmount, ref, watch } from 'vue'

import { assistantClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { AssistantPurpose } from '@/gen/wormation/v1/assistant_pb'
import { assistantDraft, assistantError, expressionDraft } from '../assistant'
import { expressionTarget, suggestionText, type Suggestion } from './expressionSuggestion'
import { isBareClock, type TemporalTarget } from './dateExpressions'
import { kindLabels } from '@/tables/values'

const props = defineProps<{
  source: string; selection: { from: number; to: number }; raw: boolean
  nodeId: string; valid: boolean; target?: TemporalTarget
}>()
const suggestion = defineModel<Suggestion>()
const emit = defineEmits<{ insert: [change: Suggestion]; formats: [] }>()
const draft = inject(expressionDraft)
const modes = ['Write', 'Explain', 'Fix'] as const
const mode = ref<typeof modes[number]>('Write')
const prompt = ref('')
const message = ref('')
const failure = ref('')
const busy = ref(false)
const target = computed(() => isBareClock(props.source, props.target)
  ? { from: 0, to: props.source.length, wrap: true }
  : expressionTarget(props.source, props.selection, props.raw))
let request: AbortController | undefined

function reset() {
  request?.abort()
  busy.value = false
  suggestion.value = undefined
  message.value = ''
  failure.value = ''
}
watch([target, mode, prompt, () => draft?.value], reset)
onBeforeUnmount(reset)

async function ask() {
  const range = target.value
  if (!range || !draft?.value || busy.value) return
  reset()
  request = new AbortController()
  const { signal } = request
  busy.value = true
  try {
    const instructions = mode.value === 'Explain'
      ? 'Explain this expression in the message. Do not propose changes.'
      : `${mode.value} one Wormation expression. Return only the replacement in the expression field, without Markdown. Prefer $now.sub for past offsets and $now.add for future offsets.`
    const text = props.source.slice(range.from, range.to)
    const destination = props.target ? `\nDestination: ${props.target.internal ? 'Internal Table' : 'PostgreSQL'} · ${kindLabels[props.target.kind]}.` : ''
    const clock = props.target?.internal ? ' For the current value use $now alone. The column supplies the format and local values use the flow time zone.' : ''
    for await (const event of assistantClient.chat({
      draft: assistantDraft(draft.value(), AssistantPurpose.EXPRESSION), purpose: AssistantPurpose.EXPRESSION, nodeId: props.nodeId,
      prompt: `${instructions}${destination}${clock}\nSelected text: ${JSON.stringify(text)}\n${prompt.value.trim()}`,
    }, { signal, timeoutMs: 90000 })) {
      if (signal.aborted) return
      if (event.status === 'failed') throw new Error(event.message || 'The assistant could not finish this request.')
      if (event.status !== 'succeeded') continue
      message.value = event.message
      if (mode.value !== 'Explain' && event.expression) {
        suggestion.value = { from: range.from, to: range.to, insert: suggestionText(event.expression, range.wrap) }
      } else if (!message.value) throw new Error('The assistant returned no answer.')
      return
    }
    throw new Error('The assistant stopped before answering. Try again.')
  } catch (error) {
    if (!signal.aborted) failure.value = assistantError(errorMessage(error))
  } finally {
    if (!signal.aborted) busy.value = false
  }
}
</script>

<template>
  <section
    aria-label="Expression assistant"
    class="h-48 space-y-2 overflow-auto rounded-md border p-2 text-sm"
  >
    <p v-if="!draft">
      The Flow assistant is unavailable. Ask a tenant admin to enable it and choose a model in Settings.
    </p>
    <template v-else>
      <div class="flex gap-1">
        <Button
          v-for="item in modes"
          :key="item"
          type="button"
          size="sm"
          :variant="item === mode ? 'secondary' : 'ghost'"
          :aria-pressed="item === mode"
          @click="mode = item"
        >
          {{ item }}
        </Button>
      </div>
      <p v-if="!target">
        Select text or place the cursor inside a placeholder first.
      </p>
      <div class="flex gap-2">
        <Input
          v-model="prompt"
          aria-label="Expression request"
          :placeholder="mode === 'Write' ? 'For example, 15 minutes ago' : 'Optional instructions'"
          @keydown.enter.prevent="ask"
        />
        <Button
          v-if="busy"
          type="button"
          variant="outline"
          @click="reset"
        >
          Stop
        </Button>
        <Button
          v-else
          type="button"
          :disabled="!target"
          @click="ask"
        >
          Ask
        </Button>
      </div>
      <p
        role="status"
        class="break-words whitespace-pre-wrap"
        :class="{ 'text-destructive': failure }"
      >
        {{ busy ? 'Waiting for the assistant…' : failure || message }}
      </p>
      <Button
        v-if="failure || message"
        type="button"
        variant="link"
        size="sm"
        @click="emit('formats')"
      >
        Format codes
      </Button>
      <div
        v-if="suggestion"
        class="flex items-start gap-2"
      >
        <code class="min-w-0 flex-1 break-all whitespace-pre-wrap">{{ suggestion.insert }}</code>
        <Button
          type="button"
          size="sm"
          :disabled="!valid"
          @click="emit('insert', suggestion)"
        >
          Insert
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
  </section>
</template>
