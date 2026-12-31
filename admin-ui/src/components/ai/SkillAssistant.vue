<script setup lang="ts">
import { Sparkles } from '@lucide/vue'
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { assistantClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { validateSkillText } from '@/flow/fields/agentLibrary'
import { AssistantPurpose, type SkillProposal } from '@/gen/wormation/v1/assistant_pb'
import SkillDiff from './SkillDiff.vue'
import { skillText } from './skillText'

type TextFields = Pick<SkillProposal, 'name' | 'description' | 'instructions'>
const props = defineProps<{
  draft: Parameters<typeof skillText>[0]
  locked: boolean
  version: number
}>()
const emit = defineEmits<{ change: [value: TextFields] }>()
const open = ref(false)
const prompt = ref('')
const turns = ref<{ role: string; text: string }[]>([])
const proposal = shallowRef<TextFields>()
const undo = shallowRef<{ previous: TextFields; expected: string }>()
const error = ref('')
const busy = ref(false)
const snapshot = (draft: typeof props.draft) => JSON.stringify([props.version, props.locked, draft])
const current = computed(() => snapshot(props.draft))
let request: AbortController | undefined

function reset() {
  request?.abort()
  busy.value = false
  proposal.value = undefined
  undo.value = undefined
  error.value = ''
  turns.value = []
  prompt.value = ''
}
onBeforeUnmount(reset)
watch(current, value => {
  if (undo.value?.expected !== value) undo.value = undefined
  if (proposal.value || busy.value) {
    request?.abort()
    busy.value = false
    proposal.value = undefined
    error.value = 'The draft changed. Ask again for an up-to-date review.'
  }
})

async function ask() {
  const question = prompt.value.trim()
  if (!question || busy.value) return
  const { signal } = request = new AbortController()
  const { name, description, instructions, aliases } = props.draft
  error.value = ''
  busy.value = true
  proposal.value = undefined
  try {
    for await (const event of assistantClient.chat({
      purpose: AssistantPurpose.SKILL, prompt: question,
      skill: { name, description, instructions, aliases, nameLocked: props.locked },
      history: turns.value.slice(-6),
    }, { signal, timeoutMs: 90000 })) {
      if (signal.aborted) return
      if (event.status === 'failed') throw new Error(event.message || 'The assistant could not finish this request.')
      if (event.status !== 'succeeded') continue
      const patch = event.skillProposal
      if (patch) {
        validateSkillText(patch)
        if (props.locked && patch.name !== name) throw new Error('Published skill names cannot change.')
        if (new Set(aliases).size !== aliases.length || aliases.length > 15 ||
          aliases.some(a => !/^[\w-]{1,64}$/.test(a) || a === 'load_skill') ||
          Object.values(props.draft.purposes).some(p => p.includes('\0') || new TextEncoder().encode(p).length > 512)) {
          throw new Error('Check required tool aliases and purposes before asking for edits.')
        }
        proposal.value = { name: patch.name, description: patch.description, instructions: patch.instructions }
      }
      turns.value = [...turns.value, { role: 'user', text: question }, { role: 'assistant', text: event.message }].slice(-6)
      prompt.value = ''
      return
    }
    throw new Error('The assistant stopped before answering. Try again.')
  } catch (e) {
    if (!signal.aborted) error.value = errorMessage(e)
  } finally {
    if (!signal.aborted) busy.value = false
  }
}

function apply() {
  const edit = proposal.value
  if (!edit) return
  const { name, description, instructions } = props.draft
  undo.value = { previous: { name, description, instructions }, expected: snapshot({ ...props.draft, ...edit }) }
  proposal.value = undefined
  emit('change', edit)
}
</script>

<template>
  <Button
    variant="outline"
    :aria-expanded="open"
    @click="open = !open; reset()"
  >
    <Sparkles /> {{ open ? 'Close Flow Assistant' : 'Ask Flow Assistant' }}
  </Button>
  <section
    v-if="open"
    aria-label="Skill assistant"
    class="min-w-0 space-y-3 rounded-md border p-4"
  >
    <p class="text-muted-foreground">
      Send shares your question, recent conversation, current name, description, instructions
      and tool aliases with the configured provider. Keep secrets out of the draft and chat.
    </p>
    <div
      v-if="turns.length"
      class="max-h-60 space-y-2 overflow-auto"
      aria-live="polite"
    >
      <p
        v-for="(turn, index) in turns"
        :key="index"
        class="whitespace-pre-wrap wrap-anywhere"
      >
        <strong>{{ turn.role === 'user' ? 'You' : 'Flow Assistant' }}:</strong> {{ turn.text }}
      </p>
    </div>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <template v-if="proposal">
      <SkillDiff
        :before="skillText(draft)"
        :after="skillText({ ...draft, ...proposal })"
      />
      <div class="flex gap-2">
        <Button @click="apply">
          Apply
        </Button>
        <Button
          variant="outline"
          @click="proposal = undefined"
        >
          Discard
        </Button>
      </div>
    </template>
    <Button
      v-else-if="undo"
      variant="outline"
      @click="emit('change', undo.previous)"
    >
      Undo
    </Button>
    <Textarea
      v-model="prompt"
      rows="2"
      :disabled="busy"
      aria-label="Ask about this skill"
      placeholder="Draft a skill, explain a step or suggest a change…"
      @keydown.ctrl.enter.prevent="ask"
      @keydown.meta.enter.prevent="ask"
    />
    <Button
      :disabled="busy || !prompt.trim()"
      @click="ask"
    >
      {{ busy ? 'Waiting for reply…' : 'Send' }}
    </Button>
  </section>
</template>
