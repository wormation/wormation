<script setup lang="ts">
import { autocompletion, closeCompletion } from '@codemirror/autocomplete'
import { CalendarClock, CircleHelp } from '@lucide/vue'
import { defaultKeymap, history, historyKeymap, isolateHistory } from '@codemirror/commands'
import { bracketMatching } from '@codemirror/language'
import { Compartment } from '@codemirror/state'
import { Decoration, EditorView, keymap, lineNumbers, placeholder } from '@codemirror/view'
import { computed, inject, nextTick, onBeforeUnmount, ref, shallowRef, useTemplateRef, watch, type AriaAttributes } from 'vue'

import { errorMessage, kvClient } from '@/api/client'
import { DATA_FIELD, dataFields, expressionInputPage, expressionNodes, expressionRunFields } from '../dataMapping'
import { codeAppearance, expressionAppearance } from './codeAppearance'
import type { DateFormat, ExpressionFunction } from '@/gen/wormation/v1/flow_pb'
import { InternalColumnKind as Kind } from '@/gen/wormation/v1/table_pb'
import { activeCall, activeExpression, dateFormatRange, expressionCompletion, expressionLanguage, firstArgument } from './expressionLanguage'
import { expressionCatalog } from './expressionCatalog'
import { emptyTemplate, nowTemplate, type FormatMode, type TemporalTarget } from './dateExpressions'
import ExpressionHelp from './ExpressionHelp.vue'
import { GROUP_FUNCTIONS, isGroupDateFormat } from '@/lib/dashboardExpressions'
import { Button } from '@/components/ui/button'

type Range = { from: number; to: number }
const props = defineProps<{ label: string; inputId?: string; control?: AriaAttributes; expanded?: boolean; compact?: boolean; raw?: boolean; transform?: boolean; range?: Range; initialSelection?: Range; target?: TemporalTarget; startNow?: boolean; column?: boolean; grouping?: boolean }>()
const model = defineModel<string>({ required: true })
const emit = defineEmits<{ focus: []; catalogError: [message: string]; selection: [range: Range] }>()
const input = inject(expressionInputPage)
const nodes = inject(expressionNodes)
const runFields = inject(expressionRunFields)
const fields = computed(() => [...dataFields(input?.value?.items ?? []), ...(runFields?.value ?? [])])
const container = useTemplateRef('container')
let editor: EditorView | undefined
const accessibility = new Compartment()
const attributes = computed(() => EditorView.contentAttributes.of({
  'aria-label': props.label,
  ...(props.inputId ? { id: props.inputId } : {}),
  ...(props.control?.['aria-describedby'] ? { 'aria-describedby': props.control['aria-describedby'] } : {}),
  ...(props.control?.['aria-required'] ? { 'aria-required': 'true' } : {}),
  ...(props.control?.['aria-invalid'] ? { 'aria-invalid': 'true' } : {}),
}))
watch(attributes, next => editor?.dispatch({ effects: accessibility.reconfigure(next) }))
const functions = shallowRef<ExpressionFunction[]>([])
const formats = shallowRef<DateFormat[]>([])
const helpTab = ref<'All' | 'Date & time' | 'Format codes'>('All')
const formatMode = ref<FormatMode>()
const bareNow = computed(() => props.column && !props.target?.internal && model.value.trim() === '$now')
const offerNow = computed(() => (props.target?.internal || props.target?.kind === Kind.TIMESTAMP) && emptyTemplate(model.value))
const help = ref(false)
const symbol = ref('')
const notice = ref('')
const failed = ref(false)
const hint = ref('')
const searching = ref(false)
const find = useTemplateRef('find')
const underline = new Compartment()
function load() {
  failed.value = false
  emit('catalogError', '')
  void expressionCatalog().then((value) => {
    // Dashboard groups run as SQL, which supports fewer functions.
    functions.value = props.grouping ? value.functions.filter(f => GROUP_FUNCTIONS.has(f.name)) : value.functions
    formats.value = (value.dateFormats ?? []).filter(f => !props.grouping || isGroupDateFormat(f.code))
    if (editor) updateHint(editor)
  }).catch((error: unknown) => {
    failed.value = true
    if (editor) emit('catalogError', errorMessage(error))
  })
}

function updateHint(view: EditorView) {
  const text = view.state.sliceDoc(0, view.state.selection.main.head)
  const active = activeExpression(text)
  const call = activeCall(active ? text.slice(active.start) : props.raw ? text : '', functions.value)
  hint.value = call ? `${call.signature}${call.parameter ? ` · ${call.parameter.label}` : ''}` : ''
  formatMode.value = call?.formatMode
}

function openHelp(contextual = false, tab: typeof helpTab.value = 'All') {
  if (!editor) return false
  closeCompletion(editor)
  const pos = editor.state.selection.main.head
  helpTab.value = contextual && formatMode.value ? 'Format codes' : tab
  symbol.value = contextual && !formatMode.value ? (editor.state.sliceDoc(0, pos).match(/[\w$]+$/u)?.[0] ?? '') +
    (editor.state.sliceDoc(pos).match(/^[\w$]+/u)?.[0] ?? '') : ''
  help.value = true
  notice.value = ''
  return true
}

function dismiss() {
  if (editor && closeCompletion(editor)) return true
  if (!help.value && !searching.value) return false
  if (searching.value) searching.value = false
  else help.value = false
  notice.value = ''
  editor?.focus()
  return true
}

function findNext() {
  const term = find.value?.value
  if (!editor || !term) return
  const text = editor.state.doc.toString()
  let pos = text.indexOf(term, editor.state.selection.main.to)
  if (pos < 0) pos = text.indexOf(term)
  notice.value = pos < 0 ? 'No match in this expression.' : ''
  if (pos >= 0) editor.dispatch({ selection: { anchor: pos, head: pos + term.length }, scrollIntoView: true })
}

function insertExample(example: string) {
  if (!editor) return
  const doc = editor.state.doc.toString()
  const { from, to } = !props.raw && emptyTemplate(doc)
    ? { from: 0, to: doc.length } : editor.state.selection.main
  const before = editor.state.sliceDoc(0, from)
  const inside = activeExpression(props.raw ? `{{${before}` : before)
  const end = activeExpression(props.raw ? `{{${editor.state.sliceDoc(0, to)}` : editor.state.sliceDoc(0, to))
  if (inside?.quote || end?.quote || inside?.start !== end?.start) {
    notice.value = 'Select an expression or move the cursor outside the quoted string.'
    return
  }
  const insert = inside ? example : `{{ ${example} }}`
  const arg = firstArgument(example)
  const anchor = from + (inside ? 0 : 3) + arg.start
  const head = anchor + arg.end - arg.start
  editor.dispatch({ changes: { from, to, insert }, selection: { anchor, head }, scrollIntoView: true,
    annotations: isolateHistory.of('full'), userEvent: 'input.help' })
  help.value = false
  notice.value = ''
  editor.focus()
}

function insertFormat(format: DateFormat) {
  if (!editor) return
  const { from, to } = editor.state.selection.main
  const text = editor.state.doc.toString()
  const range = dateFormatRange(text, from, !!props.raw, functions.value, formats.value)
  if (!range) {
    if (!formatMode.value) return insertExample(`formatDate($now, "${format.code}"${format.code.endsWith('Z') ? ', "UTC"' : ''})`)
    notice.value = 'Place the cursor inside a quoted format or in an empty format argument.'
    return
  }
  if (to > range.end) {
    notice.value = 'Keep the selection inside the quoted format.'
    return
  }
  const selection = format.pattern ? { from: range.start, to: range.end } : from === to ? range : { from, to }
  replace({ from: selection.from, to: selection.to, insert: range.quote ? format.code : JSON.stringify(format.code) })
  help.value = false
  notice.value = ''
}

function useNow() {
  if (!editor || !(bareNow.value || offerNow.value)) return
  replace({ from: 0, to: editor.state.doc.length, insert: nowTemplate })
}

function jump() {
  if (!editor || !props.range) return
  editor.dispatch({ selection: { anchor: props.range.from, head: props.range.to }, scrollIntoView: true })
  editor.focus()
}

watch(() => props.range, (r) => {
  if (!editor) return
  const marks = r && r.from < r.to && r.to <= editor.state.doc.length
    ? Decoration.set([Decoration.mark({ class: 'underline decoration-wavy decoration-destructive' }).range(r.from, r.to)])
    : Decoration.none
  editor.dispatch({ effects: underline.reconfigure(EditorView.decorations.of(marks)) })
})

function insert(expression: string) {
  if (!editor) return false
  const { from, to } = editor.state.selection.main
  const inside = activeExpression(editor.state.sliceDoc(0, from))
  const source = inside && !inside.quote ? expression.slice(2, -2).trim() : expression
  editor.dispatch({ changes: { from, to, insert: source }, selection: { anchor: from + source.length } })
  editor.focus()
  return true
}

function insertPlaceholder() {
  if (!editor) return
  const { from, to } = editor.state.selection.main
  const inside = activeExpression(editor.state.sliceDoc(0, from))
  if (inside) {
    notice.value = 'Move outside the current placeholder before adding another.'
    editor.focus()
    return
  }
  notice.value = ''
  editor.dispatch({ changes: { from, to, insert: '{{  }}' }, selection: { anchor: from + 3 } })
  editor.focus()
}

function replace({ from, to, insert }: Range & { insert: string }) {
  if (!editor) return
  editor.dispatch({ changes: { from, to, insert }, selection: { anchor: from + insert.length },
    annotations: isolateHistory.of('full'), userEvent: 'input.assistant', scrollIntoView: true })
  editor.focus()
}

defineExpose({ insert, insertPlaceholder, dismiss, jump, replace, openFormats: () => openHelp(false, 'Format codes') })

watch(container, (parent) => {
  if (!parent) return
  editor = new EditorView({
    parent,
    doc: model.value,
    selection: props.initialSelection && props.initialSelection.to <= model.value.length
      ? { anchor: props.initialSelection.from, head: props.initialSelection.to } : undefined,
    extensions: [
      expressionLanguage, codeAppearance, expressionAppearance, bracketMatching(), history(),
      underline.of([]),
      props.expanded ? [lineNumbers(), keymap.of([{ key: 'Mod-f', run: () => {
        searching.value = true
        void nextTick(() => find.value?.select())
        return true
      } }])] : [],
      keymap.of([{ key: 'F1', run: () => openHelp(true) }, { key: 'Escape', run: dismiss }]),
      keymap.of([...defaultKeymap, ...historyKeymap]),
      autocompletion({
        override: [
          (context) => expressionCompletion(context, functions.value, fields.value, nodes?.value ?? [], props.raw, props.transform, formats.value),
          async (context) => {
            if (props.grouping) return null
            const call = context.matchBefore(/\bkv\s*\(\s*['"][\w.:/-]*$/)
            if (!call) return null
            if (!props.raw && !activeExpression(context.state.sliceDoc(0, call.from))) return null
            const prefix = call.text.slice(Math.max(call.text.lastIndexOf("'"), call.text.lastIndexOf('"')) + 1)
            const controller = new AbortController()
            context.addEventListener('abort', () => controller.abort(), { onDocChange: true })
            try {
              const { entries } = await kvClient.listKeys({ prefix, live: false, limit: 25 }, { signal: controller.signal })
              if (context.aborted) return null
              return { from: context.pos - prefix.length, options: entries.map(row => ({ label: row.key, detail: `Test · ${row.kind}`, type: 'variable' })) }
            } catch { return null }
          },
        ],
        maxRenderedOptions: 8,
        activateOnTypingDelay: 20,
        interactionDelay: 0,
      }),
      placeholder('Text or {{ $json.field }}'),
      props.compact ? [] : EditorView.lineWrapping,
      accessibility.of(attributes.value),
      EditorView.updateListener.of((update) => {
        if (update.docChanged) model.value = update.state.doc.toString()
        if (update.docChanged || update.selectionSet) {
          const { from, to } = update.state.selection.main
          emit('selection', { from, to })
          updateHint(update.view)
        }
      }),
      EditorView.domEventHandlers({
        focus: () => { emit('focus') },
        dragover: (event) => {
          if (!event.dataTransfer?.types.includes(DATA_FIELD)) return false
          event.preventDefault()
          return true
        },
        drop: (event, view) => {
          const expression = event.dataTransfer?.getData(DATA_FIELD)
          if (!expression) return false
          event.stopPropagation()
          const position = view.posAtCoords({ x: event.clientX, y: event.clientY })
          if (position !== null) view.dispatch({ selection: { anchor: position } })
          return insert(expression)
        },
      }),
    ],
  })
  if (props.startNow) useNow()
  load()
})

watch(model, (value) => {
  if (!editor || editor.state.doc.toString() === value) return
  editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: value } })
})
watch([() => input?.value, () => nodes?.value, () => runFields?.value], () => {
  if (editor) closeCompletion(editor)
})

onBeforeUnmount(() => {
  editor?.destroy()
  editor = undefined
})
</script>

<template>
  <div
    :class="compact && column ? 'contents' : 'grid min-w-0 gap-1'"
    @keydown.esc="dismiss() && $event.stopPropagation()"
  >
    <div
      v-if="!compact"
      class="flex h-8 min-w-0 items-center gap-2"
    >
      <code
        class="min-w-0 flex-1 overflow-x-auto whitespace-nowrap text-xs text-muted-foreground"
        :tabindex="hint ? 0 : undefined"
        :title="hint"
      >{{ hint }}</code>
      <slot name="actions" />
      <Button
        v-if="!help && (!grouping || formatMode)"
        type="button"
        size="sm"
        variant="ghost"
        @click="openHelp(false, formatMode ? 'Format codes' : 'Date & time')"
      >
        {{ formatMode ? 'Format codes' : 'Date & time' }}
      </Button>
      <Button
        v-if="failed"
        type="button"
        size="sm"
        variant="outline"
        @click="load"
      >
        Retry
      </Button>
      <Button
        type="button"
        size="sm"
        variant="ghost"
        :aria-expanded="help"
        title="Expression help (F1)"
        @click="help ? dismiss() : openHelp()"
      >
        Help
      </Button>
    </div>
    <div
      v-if="searching"
      class="flex gap-2"
    >
      <input
        ref="find"
        aria-label="Find in expression"
        class="min-w-0 flex-1 border px-2"
        @keydown.enter.prevent="findNext"
      >
      <Button
        type="button"
        size="sm"
        @click="findNext"
      >
        Find next
      </Button>
      <Button
        type="button"
        size="sm"
        variant="ghost"
        @click="dismiss"
      >
        Close
      </Button>
    </div>
    <div :class="compact ? 'flex min-w-0 flex-1 items-start gap-0.5' : 'contents'">
      <div
        ref="container"
        class="expression-editor rounded-md border bg-background"
        :class="{ expanded, compact, 'min-w-0 flex-1': compact }"
      />
      <template v-if="compact">
        <Button
          v-if="!help"
          type="button"
          size="icon-sm"
          variant="ghost"
          :aria-label="formatMode ? 'Format codes' : 'Date & time'"
          :title="formatMode ? 'Format codes' : 'Date & time'"
          @click="openHelp(false, formatMode ? 'Format codes' : 'Date & time')"
        >
          <CalendarClock />
        </Button>
        <Button
          type="button"
          size="icon-sm"
          variant="ghost"
          aria-label="Expression help"
          :aria-expanded="help"
          title="Expression help (F1)"
          @click="help ? dismiss() : openHelp()"
        >
          <CircleHelp />
        </Button>
        <slot name="actions" />
      </template>
    </div>
    <Button
      v-if="offerNow || bareNow"
      class="justify-self-start"
      type="button"
      variant="outline"
      size="sm"
      @click="useNow"
    >
      {{ bareNow ? `Use ${nowTemplate}` : 'Use current time' }}
    </Button>
    <code
      v-if="compact && hint"
      class="min-w-0 basis-full overflow-x-auto whitespace-nowrap text-xs text-muted-foreground"
      tabindex="0"
    >{{ hint }}</code>
    <Button
      v-if="compact && failed"
      type="button"
      size="sm"
      variant="outline"
      @click="load"
    >
      Retry loading functions
    </Button>
    <p
      v-if="notice"
      role="status"
      class="basis-full text-xs text-destructive"
    >
      {{ notice }}
    </p>
    <ExpressionHelp
      v-if="help"
      :key="`${helpTab}-${symbol}`"
      class="basis-full"
      :functions="functions"
      :formats="formats"
      :initial-tab="helpTab"
      :format-mode="formatMode"
      :target="target"
      :symbol="symbol"
      :grouping="grouping"
      @insert="insertExample"
      @format="insertFormat"
      @close="dismiss"
    />
  </div>
</template>

<style scoped>
.expression-editor :deep(.cm-content) {
  padding: 0.4rem 0.55rem;
  font: inherit;
  font-family: var(--font-mono, monospace);
  font-size: 0.8rem;
}
.expression-editor :deep(.cm-editor) {
  max-height: 9rem;
}
.expression-editor.compact :deep(.cm-editor) {
  height: calc(2rem - 2px);
}
.expression-editor.compact :deep(.cm-content) {
  padding: 0.3rem 0.15rem;
  line-height: 1.25rem;
}
.expression-editor.expanded :deep(.cm-editor) {
  height: clamp(7rem, 20dvh, 14rem);
  max-height: none;
}
.expression-editor :deep(.cm-scroller) {
  overflow: auto;
}
</style>
