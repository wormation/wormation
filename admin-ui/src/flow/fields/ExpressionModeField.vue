<script setup lang="ts">
import { computed, defineAsyncComponent, inject, ref, useTemplateRef, watch, type AriaAttributes } from 'vue'

import SegmentedControl from '@/components/SegmentedControl.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { DATA_ARRAY_PATH, DATA_FIELD, DATA_OBJECT_PATH, insertTemplate, mappingTarget, allowMapping, type MappedPath } from '../dataMapping'
import type { RuntimeParameterType } from '../schema'
import { fixedSource, fixedValue, isExpression, MAX_EXPRESSION_BYTES } from './expressionValue'
import ExpressionButton from './ExpressionButton.vue'
import type ExpressionEditorComponent from './ExpressionEditor.vue'

const ExpressionEditor = defineAsyncComponent(() => import('./ExpressionEditor.vue'))
const props = defineProps<{
  inputId: string; label: string; nodeId: string; runId?: string; placeholder?: string
  runtimeType?: RuntimeParameterType; readonly?: boolean; mapPath?: 'array' | 'object'; preferExpression?: boolean
  control?: AriaAttributes; multiline?: boolean
  previewIssue?: (value: unknown) => string
}>()
const emit = defineEmits<{ 'map-path': [path: string] }>()
const model = defineModel<unknown>()
const binding = defineModel<string>('binding')
const expression = ref<boolean>()
const confirmPlain = ref(false)
const error = ref('')
const editor = useTemplateRef<InstanceType<typeof ExpressionEditorComponent>>('editor')
const expand = useTemplateRef('expand')
const selection = ref<{ from: number; to: number }>()
const container = useTemplateRef('container')
const target = inject(mappingTarget)
const options = [{ value: 'plain', label: 'Plain' }, { value: 'expression', label: 'Expression' }]
const source = computed({
  get: () => {
    const value = model.value
    if (props.runtimeType) {
      return binding.value ?? (value === undefined ? '{{  }}' : `{{ ${JSON.stringify(value)} }}`)
    }
    return typeof value === 'string' ? value : value === undefined ? '' : JSON.stringify(value)
  },
  set: (value: string) => {
    error.value = ''
    if (props.runtimeType) binding.value = value
    else model.value = value
  },
})
const plainText = computed(() => {
  const value = props.runtimeType ? model.value : fixedValue(model.value)
  return typeof value === 'string' ? value : value === undefined ? '' : JSON.stringify(value)
})
// SQL parameters can arrive as either a JSON array or its editable source.
const template = computed(() => props.preferExpression ? source.value : model.value)
const escaped = computed(() => props.preferExpression && fixedValue(model.value) !== model.value)
const inExpression = computed(() => (expression.value ?? (props.preferExpression && !escaped.value))
  || (props.runtimeType ? binding.value !== undefined : isExpression(template.value)))
const resultHint = computed(() => {
  if (!props.runtimeType) return ''
  if (props.mapPath) return 'Return a dotted field path as a string.'
  if (props.runtimeType === 'select') return 'Return an available option.'
  if (props.runtimeType === 'json') return 'Return a JSON value.'
  const article = props.runtimeType === 'array' || props.runtimeType === 'object' ? 'an' : 'a'
  return `Return ${article} ${props.runtimeType}.`
})

function plain(value: unknown) {
  const encoded = !props.runtimeType && typeof value === 'string' ? fixedSource(value) : value
  if (typeof encoded === 'string' && encoded !== value
    && new TextEncoder().encode(encoded).length > MAX_EXPRESSION_BYTES) {
    error.value = 'This literal contains {{ and exceeds the expression size limit.'
    return false
  }
  error.value = ''
  model.value = encoded
  return true
}

function plainMultiline(event: Event) {
  if (event.target instanceof HTMLTextAreaElement) plain(event.target.value)
}

function selectMode(value: string) {
  if (value === 'expression') {
    if (escaped.value) source.value = plainText.value
    expression.value = true
    return
  }
  if (props.runtimeType) {
    binding.value = undefined
    expression.value = false
    error.value = ''
  } else if (isExpression(template.value)) confirmPlain.value = true
  else expression.value = false
}

function keepLiteral() {
  if (!plain(template.value)) return
  expression.value = false
  confirmPlain.value = false
}

function map(value: string, input?: EventTarget | null) {
  if (props.readonly || !container.value?.isConnected) return false
  const wasExpression = inExpression.value
  expression.value = true
  if (editor.value?.insert(value)) return true
  if (props.runtimeType) {
    source.value = value
    return true
  }
  if (!wasExpression) {
    const text = plainText.value
    const field = input instanceof HTMLInputElement || input instanceof HTMLTextAreaElement ? input : undefined
    const from = field?.selectionStart ?? text.length
    const to = field?.selectionEnd ?? from
    source.value = fixedSource(text.slice(0, from), true) + value + fixedSource(text.slice(to))
  } else {
    source.value = insertTemplate(value, source.value, input)
  }
  return true
}

function focus(event?: FocusEvent) {
  if (props.readonly) return
  target?.((value, path) => props.mapPath
    ? insertPath(path)
    : map(value, event?.target))
}

// The last drop may be valid for the new kind.
watch(() => props.mapPath, () => { error.value = '' })

function insertPath(paths?: MappedPath) {
  const path = props.mapPath === 'object' ? paths?.objectPath : paths?.arrayPath
  if (props.readonly || !container.value?.isConnected) return false
  if (!path) {
    error.value = `Choose an ${props.mapPath} from Input with a dotted field path.`
    return true
  }
  error.value = ''
  expression.value = false
  emit('map-path', path)
  return true
}

function dropPath(event: DragEvent) {
  if (!props.mapPath || !event.dataTransfer?.types.includes(DATA_FIELD)) return
  event.preventDefault()
  event.stopPropagation()
  insertPath({
    arrayPath: event.dataTransfer.getData(DATA_ARRAY_PATH),
    objectPath: event.dataTransfer.getData(DATA_OBJECT_PATH),
  })
}

function drop(event: DragEvent) {
  const value = event.dataTransfer?.getData(DATA_FIELD)
  if (!value) return
  event.preventDefault()
  event.stopPropagation()
  map(value, event.target)
}
</script>

<template>
  <div
    ref="container"
    class="grid min-w-0 gap-1"
    @dragover.capture="allowMapping($event, !!mapPath && !readonly)"
    @drop.capture="dropPath"
  >
    <div
      v-if="!readonly"
      class="flex flex-wrap items-center justify-between gap-1"
    >
      <SegmentedControl
        :model-value="inExpression ? 'expression' : 'plain'"
        :options="options"
        :aria-label="`${label} value mode`"
        @update:model-value="selectMode"
      />
      <ExpressionButton
        v-if="inExpression"
        ref="expand"
        :selection="selection"
        :preview-issue="previewIssue"
        :value="source"
        :node-id="props.nodeId"
        :run-id="props.runId"
        template-mode
        @apply="source = $event"
      />
    </div>
    <div
      v-if="confirmPlain"
      role="group"
      aria-label="Convert expression to plain text"
      class="flex flex-wrap items-center gap-1 text-xs"
    >
      Keep the expression source as literal text?
      <Button
        type="button"
        size="sm"
        variant="outline"
        @click="keepLiteral"
      >
        Keep as text
      </Button>
      <Button
        type="button"
        size="sm"
        variant="ghost"
        @click="confirmPlain = false"
      >
        Cancel
      </Button>
    </div>
    <code
      v-if="readonly && inExpression"
      :id="inputId"
      :aria-label="label"
      :aria-describedby="control?.['aria-describedby']"
      class="break-all whitespace-pre-wrap text-xs"
    >{{ source }}</code>
    <template v-else-if="inExpression">
      <ExpressionEditor
        :key="inputId"
        ref="editor"
        v-model="source"
        :control="control"
        :input-id="inputId"
        :label="label"
        @focus="focus()"
        @selection="selection = $event"
        @catalog-error="error = $event"
      >
        <template #actions>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            @click="expand?.show(true)"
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
      <p
        v-if="resultHint"
        class="text-xs text-muted-foreground"
      >
        {{ resultHint }} Evaluated using the first input item.
      </p>
    </template>
    <div
      v-else
      @focusin="focus"
      @dragover="allowMapping($event, !readonly)"
      @drop="drop"
    >
      <slot
        :value="runtimeType ? model : fixedValue(model)"
        :update="plain"
      >
        <textarea
          v-if="multiline"
          :id="inputId"
          :aria-label="label"
          :placeholder="placeholder"
          :disabled="readonly"
          :value="plainText"
          class="w-full rounded-md border bg-background p-2"
          @input="plainMultiline"
        />
        <Input
          v-else
          :id="inputId"
          :aria-label="label"
          :placeholder="placeholder"
          :disabled="readonly"
          :model-value="plainText"
          class="h-8"
          @update:model-value="plain"
        />
      </slot>
      <p
        v-if="escaped && !readonly"
        class="text-xs text-muted-foreground"
      >
        Placeholders are saved as literal text. Choose Expression to evaluate them.
      </p>
      <p
        v-if="mapPath && !readonly"
        class="text-xs text-muted-foreground"
      >
        Enter a dotted path such as <code>parent.items</code>, or drop an {{ mapPath }} from Input.
        <template v-if="mapPath === 'object'">
          Leave empty to split the whole item.
        </template>
      </p>
    </div>
    <p
      v-if="error"
      role="status"
      class="text-xs text-destructive"
    >
      {{ error }}
    </p>
  </div>
</template>
