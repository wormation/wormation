<script setup lang="ts">
import { computed, inject, ref, useTemplateRef, watch } from 'vue'

import JsonView from '@/components/JsonView.vue'
import { errorMessage, flowClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { expressionInputPage } from '../dataMapping'
import { editorEnvironment } from '../environment'
import { useEditorTimezone } from '../timezone'
import ExpressionEditor from './ExpressionEditor.vue'
import ExpressionAssistant from './ExpressionAssistant.vue'
import type { Suggestion } from './expressionSuggestion'
import { isBareClock, nowTemplate, type TemporalTarget } from './dateExpressions'
import { kindLabels } from '@/tables/values'

const props = defineProps<{ value?: string; nodeId: string; runId?: string; asking?: boolean; templateMode?: boolean; selection?: { from: number; to: number }; target?: TemporalTarget; column?: boolean; previewIssue?: (value: unknown) => string }>()
const environment = inject(editorEnvironment, ref(''))
const timezone = useEditorTimezone()
const previewZone = ref('')
const page = inject(expressionInputPage)
const sample = computed(() => {
  const input = page?.value
  return input?.nodeId === props.nodeId && input.runId === props.runId ? input : undefined
})
const emit = defineEmits<{ apply: [value: string]; close: [] }>()
const source = ref(props.templateMode || props.value?.includes('{{') ? props.value ?? '' : `{{ ${props.value ? JSON.stringify(props.value) : '$json'} }}`)
const editor = useTemplateRef('editor')
const asking = ref(props.asking)
const selection = ref(props.selection ?? { from: 0, to: 0 })
const raw = computed(() => !props.templateMode && !source.value.includes('{{'))
const suggestion = ref<Suggestion>()
const preview = computed(() => {
  const change = suggestion.value
  return change ? source.value.slice(0, change.from) + change.insert + source.value.slice(change.to) : source.value
})
const result = ref('')
const valueIssue = computed(() => result.value && !missingSample.value && props.previewIssue?.(JSON.parse(result.value)))
const resultType = ref('')
const range = ref<{ from: number; to: number }>()
const error = ref('')
const temporalError = ref<string>()
const formatWarning = ref('')
const missingSample = ref(false)
const temporalKind = computed(() => props.target?.internal ? props.target.kind : undefined)
const hint = ref('')
const pending = ref(true)
const previewRunId = computed(() => !page || sample.value ? props.runId : undefined)
const sampleDescription = computed(() => {
  if (sample.value) return `${sample.value.label}, item ${sample.value.offset + 1}`
  return previewRunId.value ? 'the first input item of the current run' : 'an empty input item'
})

watch([previewRunId, sample, () => props.nodeId, environment, () => props.target?.kind, temporalKind, timezone], () => {
  asking.value = false
  suggestion.value = undefined
})
watch([preview, previewRunId, sample, () => props.nodeId, environment, temporalKind, () => props.target?.kind, timezone], ([source, runId, sample, nodeId, environment, kind], _, cleanup) => {
  const request = new AbortController()
  pending.value = true
  error.value = ''
  temporalError.value = undefined
  formatWarning.value = ''
  previewZone.value = ''
  missingSample.value = false
  result.value = ''
  range.value = undefined
  resultType.value = ''
  const delay = setTimeout(async () => {
    try {
      if (props.templateMode && !source.includes('{{') && !isBareClock(source, props.target)) {
        result.value = JSON.stringify(source)
        resultType.value = 'text'
        if (props.column && source.trim() === '$now') formatWarning.value = 'Bare $now is literal text in this column. Use {{ $now }}.'
        return
      }
      const response = await flowClient.previewExpression({
        timezone: timezone.value.preference,
        expression: source, runId, nodeId, environment, diagnostics: true, temporalKind: kind,
        sample: runId && sample ? { sourceNodeId: sample.sourceNodeId, sourcePort: sample.sourcePort, offset: sample.offset } : undefined,
        draftItemJson: sample && !runId ? JSON.stringify(sample.items[0]) : undefined,
      }, { signal: request.signal })
      if (!request.signal.aborted) {
        temporalError.value = response.temporalError
        formatWarning.value = response.formatWarning
        previewZone.value = response.effectiveTimezone
        missingSample.value = response.missingSample
        if (response.diagnostic) {
          const { start, end, message } = response.diagnostic
          if (start !== undefined && end !== undefined && start < end && end <= source.length) range.value = { from: start, to: end }
          error.value = message
          return
        }
        const value: unknown = JSON.parse(response.resultJson)
        resultType.value = value === null ? 'null' : Array.isArray(value) ? 'array' : typeof value
        result.value = JSON.stringify(value, null, 2)
      }
    } catch (err) {
      if (!request.signal.aborted) error.value = errorMessage(err)
    } finally {
      if (!request.signal.aborted) pending.value = false
    }
  }, 250)
  cleanup(() => {
    clearTimeout(delay)
    request.abort()
  })
}, { immediate: true })
</script>

<template>
  <Dialog
    :open="true"
    @update:open="!$event && emit('close')"
  >
    <DialogContent
      class="max-h-[92dvh] grid-cols-1 overflow-y-auto sm:max-w-2xl"
      @escape-key-down="editor?.dismiss() && $event.preventDefault()"
    >
      <DialogHeader>
        <DialogTitle>Edit expression</DialogTitle>
        <DialogDescription>
          Preview uses {{ sampleDescription }}. The full input, item index and linked ancestry may differ when the node runs. Use Ctrl+Space for suggestions.
        </DialogDescription>
      </DialogHeader>
      <ExpressionEditor
        ref="editor"
        v-model="source"
        label="Expression"
        :raw="raw"
        :target="target"
        :column="column"
        :initial-selection="selection"
        :range="suggestion ? undefined : range"
        expanded
        @selection="selection = $event"
        @catalog-error="hint = $event"
      >
        <template #actions>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            :aria-expanded="asking"
            @click="asking = !asking"
          >
            Ask AI
          </Button>
        </template>
      </ExpressionEditor>
      <Button
        type="button"
        class="justify-self-start"
        variant="ghost"
        size="sm"
        @click="editor?.insertPlaceholder()"
      >
        Insert placeholder
      </Button>
      <ExpressionAssistant
        v-if="asking"
        v-model="suggestion"
        :source="source"
        :selection="selection"
        :raw="raw"
        :node-id="nodeId"
        :target="target"
        :valid="!pending && !error && !temporalError && !formatWarning"
        @formats="editor?.openFormats()"
        @insert="editor?.replace($event); suggestion = undefined"
      />
      <div class="h-[clamp(7rem,20dvh,14rem)] space-y-1 overflow-auto break-words">
        <h3 class="text-sm font-medium">
          {{ suggestion ? 'Suggestion preview' : 'Preview' }}{{ resultType ? ` · ${resultType}` : '' }}
        </h3>
        <p
          v-if="previewZone"
          class="text-xs text-muted-foreground"
        >
          {{ timezone.source }}: {{ previewZone }}
        </p>
        <p
          v-if="hint"
          class="text-xs text-muted-foreground"
        >
          {{ hint }}
        </p>
        <p
          v-if="valueIssue"
          role="status"
          class="text-sm text-destructive"
        >
          {{ valueIssue }}
        </p>
        <p
          v-if="formatWarning"
          class="text-sm text-destructive"
          role="status"
        >
          {{ formatWarning }}
          <Button
            type="button"
            variant="link"
            size="sm"
            @click="editor?.openFormats()"
          >
            Format codes
          </Button>
        </p>
        <p
          v-if="temporalKind && temporalError !== undefined"
          class="text-xs"
          :class="temporalError ? 'text-destructive' : 'text-muted-foreground'"
          role="status"
        >
          {{ temporalError ? `${kindLabels[temporalKind]}: ${temporalError}` : `Fits ${kindLabels[temporalKind]}` }}
          <Button
            v-if="temporalError && !suggestion && source.trim() !== nowTemplate"
            type="button"
            variant="link"
            size="sm"
            @click="editor?.replace({ from: 0, to: source.length, insert: nowTemplate })"
          >
            Use current time
          </Button>
        </p>
        <p
          v-if="pending || error"
          role="status"
          class="text-sm"
          :class="error ? 'text-destructive' : 'text-muted-foreground'"
        >
          {{ error || 'Evaluating…' }}
          <Button
            v-if="range && !suggestion"
            type="button"
            size="sm"
            variant="link"
            @click="editor?.jump()"
          >
            Go to error
          </Button>
        </p>
        <JsonView
          v-else
          class="max-h-48 overflow-auto rounded-md border bg-muted p-2 text-sm"
          :text="result"
        />
        <p
          v-if="missingSample"
          class="text-xs text-muted-foreground"
        >
          No sample is selected. Missing fields evaluate to null. The result is unverified.
        </p>
      </div>
      <DialogFooter>
        <Button
          variant="ghost"
          @click="emit('close')"
        >
          Cancel
        </Button>
        <Button
          :disabled="!!suggestion || (!templateMode && !source.trim())"
          @click="emit('apply', templateMode || source.includes('{{') ? source : `{{ ${source} }}`)"
        >
          Apply expression
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
