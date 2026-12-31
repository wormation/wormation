<script setup lang="ts">
import { Sparkles } from '@lucide/vue'
import { computed, onScopeDispose, ref, watch } from 'vue'
import { toast } from 'vue-sonner'

import { assistantClient, errorMessage, flowClient } from '@/api/client'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from '@/components/ui/sheet'
import { Textarea } from '@/components/ui/textarea'
import { AssistantPurpose, type AssistantTraceNode } from '@/gen/wormation/v1/assistant_pb'
import type { DateFormat, Flow } from '@/gen/wormation/v1/flow_pb'
import { useEditorTimezone } from './timezone'
import { topics, type GuideArticle, type GuideTopicId } from '@/help/topics'

import {
  type AssistantEntry, type Proposal, appliedDraft, assistantDraft, assistantError,
  draftChanges, requireCurrent, restorePins,
} from './assistant'
import DateFormatReference from './fields/DateFormatReference.vue'
import { expressionCatalog } from './fields/expressionCatalog'

type Turn = {
  role: 'user' | 'assistant'
  text: string
  evidence?: { runId: string; nodes: AssistantTraceNode[] }
}
type Editor = {
  draft: () => Flow
  pinPorts: (id: string) => readonly string[] | undefined
  applyDraft: (draft: Flow) => boolean
  entry?: AssistantEntry
  readonly?: boolean
  runId?: string
}
const props = defineProps<{ context: Editor | { topic: GuideTopicId } }>()
const timezone = useEditorTimezone()
const editor = computed(() => 'draft' in props.context ? props.context : undefined)
const page = computed(() => 'topic' in props.context ? topics[props.context.topic] : undefined)
async function guideText(topic: GuideTopicId) {
  const { title, load } = topics[topic]
  const article: GuideArticle = (await load()).default
  return [title, article.intro, ...article.sections.flatMap(section => [
    section.title, ...section.paragraphs ?? [], ...section.steps ?? [],
  ])].join('\n').slice(0, 16000)
}
const emit = defineEmits<{ trace: [nodeId: string] }>()
const open = defineModel<boolean>('open', { required: true })
const modes = [
  { mode: AssistantPurpose.EDIT, label: 'Build or edit a flow' },
  { mode: AssistantPurpose.EXPLAIN, label: 'Explain an execution' },
  { mode: AssistantPurpose.EXPRESSION, label: 'Write an expression' },
  { mode: AssistantPurpose.CONFIGURE, label: 'Configure from API docs' },
]
const modeOptions = modes.map(({ mode, label }) => ({ value: String(mode), label }))
const purpose = ref(AssistantPurpose.EDIT)
const prompt = ref('')
const docs = ref('')
const turns = ref<Turn[]>([])
const proposal = ref<Proposal>()
const expression = ref('')
const expressionSample = ref('')
const previewValid = ref(false)
const formats = ref<DateFormat[]>()
const search = ref('')
const formatError = ref('')
async function showFormats() {
  if (formats.value) {
    formats.value = undefined
    return
  }
  formatError.value = ''
  search.value = ''
  try {
    formats.value = (await expressionCatalog()).dateFormats
  } catch (failure) {
    formatError.value = errorMessage(failure)
  }
}
const error = ref('')
const status = ref('')
const applying = ref(false)
const changed = computed(() => proposal.value && draftChanges(proposal.value))
let active: AbortController | undefined

watch(() => editor.value?.entry, (entry) => {
  if (!entry || status.value) return
  purpose.value = entry.purpose
  prompt.value = entry.prompt ?? ''
}, { immediate: true })

onScopeDispose(() => active?.abort())
watch(open, visible => { if (!visible) active?.abort() })

function selectMode(value?: string) {
  const mode = modes.find((option) => String(option.mode) === value)
  if (mode) purpose.value = mode.mode
}

async function ask() {
  const text = prompt.value.trim()
  if (!text || status.value || applying.value) return
  const base = editor.value?.draft()
  const history = turns.value.slice(-6).map(({ role, text }) => ({ role, text }))
  const runId = editor.value?.runId
  turns.value = [...turns.value.slice(-38), { role: 'user', text }]
  prompt.value = ''
  proposal.value = undefined
  expression.value = ''
  expressionSample.value = ''
  error.value = ''
  status.value = 'Submitting…'
  active = new AbortController()
  const { signal } = active
  try {
    const sent = base && assistantDraft(base, purpose.value, editor.value?.pinPorts)
    const request = 'topic' in props.context ? {
      prompt: text, history, purpose: AssistantPurpose.GUIDE, guideText: await guideText(props.context.topic),
    } : {
      draft: sent, prompt: text, history, purpose: purpose.value,
      runId, nodeId: editor.value?.entry?.nodeId, documentationUrl: docs.value.trim(),
    }
    if (signal.aborted) return
    for await (const event of assistantClient.chat(request, { signal, timeoutMs: 90000 })) {
      if (signal.aborted) return
      if (event.status === 'failed') {
        error.value = event.message || 'The assistant could not finish this request.'
      } else if (event.status === 'succeeded') {
        turns.value.push({
          role: 'assistant',
          text: event.message,
          evidence: runId && event.traceNodes.length ? { runId, nodes: event.traceNodes } : undefined,
        })
        if (base && sent) {
          expression.value = event.expression
          if (event.proposal) {
            const review = { id: event.jobId, base, sent, preview: event.proposal, mapping: event.pinMapping }
            restorePins(review) // Validate ownership before offering Apply.
            proposal.value = review
          }
        }
      } else {
        status.value = event.status === 'running' ? 'Waiting for the model…' : 'Queued…'
      }
    }
  } catch (failure) {
    if (!signal.aborted) error.value = assistantError(errorMessage(failure))
  } finally {
    status.value = ''
  }
}

async function apply() {
  const current = proposal.value
  if (!current || !editor.value || editor.value.readonly || status.value || applying.value) return
  applying.value = true
  error.value = ''
  active = new AbortController()
  const { signal } = active
  try {
    requireCurrent(current, editor.value.draft())
    const { draft, pinMapping } = await assistantClient.applyProposal({ jobId: current.id, draft: current.sent }, { signal })
    if (signal.aborted) return
    if (!draft) throw new Error('The assistant did not return a draft.')
    requireCurrent(current, editor.value.draft())
    if (!editor.value.applyDraft(appliedDraft(current, draft, pinMapping))) {
      throw new Error('The draft is no longer available or has changed. Request a fresh proposal.')
    }
    proposal.value = undefined
    turns.value.push({ role: 'assistant', text: 'Applied to the draft. Save the flow to keep these changes.' })
    open.value = false
    toast.success('Changes applied to draft', { description: 'Save the draft to keep them.' })
  } catch (failure) {
    if (!signal.aborted) error.value = assistantError(errorMessage(failure))
  } finally {
    applying.value = false
  }
}

let previewRequest: AbortController | undefined
watch([expression, () => editor.value?.entry?.nodeId, () => editor.value?.runId, timezone], () => {
  previewRequest?.abort()
  expressionSample.value = ''
  previewValid.value = false
  // Use the evaluator for suggestions, including computed formats and
  // invented functions that cannot be recognized by a list of date names.
  if (expression.value) void previewExpression()
})
onScopeDispose(() => previewRequest?.abort())

async function previewExpression() {
  previewRequest?.abort()
  previewRequest = new AbortController()
  const { signal } = previewRequest
  previewValid.value = false
  expressionSample.value = 'Checking suggestion…'
  try {
    const nodeId = editor.value?.entry?.nodeId
    const result = await flowClient.previewExpression({
      timezone: timezone.value.preference,
      expression: expression.value, nodeId, runId: nodeId ? editor.value?.runId : undefined, diagnostics: true,
    }, { signal })
    if (signal.aborted) return
    previewValid.value = !result.diagnostic && !result.formatWarning
    expressionSample.value = [result.formatWarning, result.missingSample ? 'No input sample. Result unverified.' : '',
      result.diagnostic?.message || result.resultJson].filter(Boolean).join(' ')
  } catch (failure) {
    if (!signal.aborted) expressionSample.value = errorMessage(failure)
  }
}

async function copyExpression() {
  if (!previewValid.value) return
  try {
    await navigator.clipboard.writeText(expression.value)
  } catch {
    error.value = 'Could not copy the expression.'
  }
}
</script>

<template>
  <Sheet v-model:open="open">
    <SheetContent class="flex w-full flex-col gap-0 sm:max-w-lg">
      <SheetHeader class="border-b">
        <SheetTitle class="flex items-center gap-2">
          <Sparkles class="size-4 text-primary-text" /> Flow assistant
        </SheetTitle>
        <SheetDescription>
          {{ page ? `User Guide · ${page.title}` : 'Review a proposed change before adding it to your draft.' }}
        </SheetDescription>
      </SheetHeader>
      <p class="border-b px-4 py-2 text-xs text-muted-foreground">
        {{ page ? 'Only your messages and the guide text are shared with the model. It cannot see live data or make changes.' : 'Run input sharing follows your tenant’s Flow assistant settings.' }}
      </p>
      <p
        v-if="error"
        role="alert"
        class="mx-4 mt-2 rounded-md border border-destructive/30 bg-destructive/5 p-2 text-sm text-destructive"
      >
        {{ error }}
      </p>
      <div class="flex min-h-0 flex-1 flex-col">
        <div
          class="min-h-0 flex-1 space-y-3 overflow-auto p-4"
          aria-live="polite"
        >
          <p
            v-if="!turns.length"
            class="text-sm text-muted-foreground"
          >
            {{ page ? `What would you like to know about ${page.title}?` : 'Describe the automation you want, or select a run to ask what happened.' }}
          </p>
          <div
            v-for="(turn, index) in turns"
            :key="index"
            class="space-y-2 break-words text-sm"
            :class="turn.role === 'user' ? 'ml-6 rounded-md bg-muted p-3' : 'mr-6'"
          >
            <p class="whitespace-pre-wrap">
              {{ turn.text }}
            </p>
            <ul
              v-if="turn.evidence?.runId === editor?.runId && turn.evidence"
              class="flex flex-wrap gap-1"
              aria-label="Trace evidence"
            >
              <li
                v-for="node in turn.evidence.nodes"
                :key="node.nodeId"
              >
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  @click="emit('trace', node.nodeId); open = false"
                >
                  Trace: {{ node.name }}
                </Button>
              </li>
            </ul>
          </div>
          <p
            v-if="status"
            role="status"
            class="text-sm text-muted-foreground"
          >
            {{ status }}
          </p>
          <article
            v-if="proposal && changed"
            class="space-y-2 border-l-2 border-primary bg-muted/40 p-3 text-sm"
          >
            <h3 class="font-semibold">
              Proposed draft
            </h3>
            <p v-if="proposal.base.name !== proposal.preview.name">
              Rename to {{ proposal.preview.name }}
            </p>
            <p v-if="changed.removedPins.length">
              Applying this edit removes pinned output from {{ changed.removedPins.map(node => node.id).join(', ') }}.
            </p>
            <ul class="space-y-1 font-mono text-xs">
              <li
                v-for="node in changed.renamed"
                :key="node.to"
              >
                ID {{ node.from }} → {{ node.to }}
              </li>
              <li
                v-for="node in changed.added"
                :key="node.id"
              >
                + {{ node.id }} ({{ node.type }})
              </li>
              <li
                v-for="node in changed.changed"
                :key="node.id"
              >
                ~ {{ node.id }} ({{ node.type }})
              </li>
              <li
                v-for="node in changed.removed"
                :key="node.id"
              >
                − {{ node.id }} ({{ node.type }})
              </li>
            </ul>
            <p class="text-xs text-muted-foreground">
              {{ changed.addedConnections }} connections added, {{ changed.removedConnections }} removed
            </p>
            <div class="flex gap-2">
              <Button
                size="sm"
                :disabled="editor?.readonly || !!status || applying"
                @click="apply"
              >
                Apply to draft
              </Button>
              <Button
                size="sm"
                variant="ghost"
                :disabled="applying"
                @click="proposal = undefined"
              >
                Discard
              </Button>
            </div>
          </article>
          <article
            v-if="expression"
            class="space-y-2"
          >
            <pre class="whitespace-pre-wrap break-words rounded-md border bg-muted p-2 text-xs">{{ expression }}</pre>
            <p class="text-xs text-muted-foreground">
              {{ timezone.source }}: {{ timezone.effective }}
            </p>
            <p
              v-if="expressionSample"
              class="break-words text-xs text-muted-foreground"
            >
              {{ expressionSample }}
            </p>
            <div class="flex flex-wrap gap-2">
              <Button
                variant="outline"
                size="sm"
                @click="previewExpression"
              >
                Preview expression
              </Button>
              <Button
                variant="ghost"
                size="sm"
                :disabled="!previewValid"
                @click="copyExpression"
              >
                Copy
              </Button>
            </div>
          </article>
          <template v-if="!page && purpose === AssistantPurpose.EXPRESSION">
            <Button
              type="button"
              size="sm"
              variant="link"
              :aria-expanded="!!formats"
              @click="showFormats"
            >
              {{ formatError ? 'Retry loading format codes' : 'Format codes' }}
            </Button>
            <p
              v-if="formatError"
              class="text-sm text-destructive"
            >
              {{ formatError }}
            </p>
            <template v-if="formats">
              <Input
                v-model="search"
                type="search"
                aria-label="Search format codes"
                placeholder="Search, e.g. month or %M"
              />
              <DateFormatReference
                :formats="formats"
                :query="search"
              />
            </template>
          </template>
        </div>
        <form
          class="space-y-2 border-t p-4"
          @submit.prevent="ask"
        >
          <SimpleSelect
            v-if="!page"
            :options="modeOptions"
            :model-value="String(purpose)"
            :disabled="!!status"
            @update:model-value="selectMode"
          />
          <Input
            v-if="purpose === AssistantPurpose.CONFIGURE"
            v-model="docs"
            type="url"
            placeholder="Public API documentation URL"
            aria-label="Documentation URL"
          />
          <Textarea
            v-model="prompt"
            aria-label="Message to assistant"
            :placeholder="page ? 'Ask how to use this page…' : 'Describe what you want to do…'"
            maxlength="8000"
            rows="3"
          />
          <Button
            type="submit"
            :disabled="!!status || applying || !prompt.trim()"
          >
            Ask assistant
          </Button>
        </form>
      </div>
    </SheetContent>
  </Sheet>
</template>
