<script setup lang="ts">
import { autocompletion, type Completion } from '@codemirror/autocomplete'
import { defaultKeymap, historyKeymap, isolateHistory } from '@codemirror/commands'
import { Transaction } from '@codemirror/state'
import { dropCursor, EditorView, keymap, placeholder } from '@codemirror/view'
import { onMounted, onBeforeUnmount, ref, watch } from 'vue'
import { codeEditor } from './codeEditor'
import { sqlDragType, type Dialect } from './sql'

const props = defineProps<{
  inputId: string; label: string; example?: string; required?: boolean; dialect: Dialect
  expanded?: boolean; readonly?: boolean; names?: Completion[]
  takeDrop?: (token: string) => string | undefined
}>()
const model = defineModel<string>({ required: true })
const host = ref<HTMLElement>()
const fallback = ref<HTMLTextAreaElement>()
const failed = ref(false)
let editor: EditorView | undefined

onMounted(async () => {
  try {
    const { PostgreSQL, MySQL, MariaSQL, MSSQL, PLSQL, sql } = await import('@codemirror/lang-sql')
    if (!host.value) return
    const dialect = { PostgreSQL, MySQL, MariaDB: MariaSQL, 'SQL Server': MSSQL, Oracle: PLSQL }[props.dialect]
    editor = new EditorView({
      parent: host.value, doc: model.value,
      extensions: [
        ...codeEditor(!!props.readonly),
        sql({ dialect, upperCaseKeywords: true }),
        EditorView.contentAttributes.of({
          id: props.inputId, 'aria-label': props.label, 'aria-required': String(!!props.required),
          'aria-readonly': String(!!props.readonly), tabindex: '0',
        }),
        placeholder(props.example ?? ''),
        ...(props.expanded && !props.readonly ? [
          dropCursor(),
          EditorView.theme({
            '.cm-dropCursor': {
              zIndex: '5',
              borderLeft: 'none',
              width: '3px',
              marginLeft: '-1.5px',
              backgroundColor: 'color-mix(in oklch, var(--primary) 75%, var(--foreground))',
              boxShadow: '0 0 0 1px var(--background), 0 0 0 4px color-mix(in oklch, var(--primary) 22%, transparent)',
            },
            '.cm-dropCursor::before, .cm-dropCursor::after': {
              content: '""', position: 'absolute', left: '-3px', width: '9px', height: '3px',
              borderRadius: '2px', backgroundColor: 'inherit',
            },
            '.cm-dropCursor::before': { top: '-1px' },
            '.cm-dropCursor::after': { bottom: '-1px' },
          }),
          EditorView.domEventHandlers({
            dragover(event) {
              if (!event.dataTransfer?.types.includes(sqlDragType)) return false
              event.dataTransfer.dropEffect = 'copy'
              return true
            },
            drop(event, view) {
              if (!event.dataTransfer?.types.includes(sqlDragType)) return false
              const text = props.takeDrop?.(event.dataTransfer.getData(sqlDragType))
              const pos = view.posAtCoords({ x: event.clientX, y: event.clientY })
              if (text && pos !== null && !props.readonly) {
                view.dispatch({
                  changes: { from: pos, insert: text }, selection: { anchor: pos + text.length },
                  annotations: isolateHistory.of('full'), scrollIntoView: true, userEvent: 'input.drop',
                })
                view.focus()
              }
              return true
            },
          }),
        ] : []),
        ...(props.readonly ? [] : [
          autocompletion(), keymap.of([...defaultKeymap, ...historyKeymap]),
          dialect.language.data.of({ autocomplete: (context: import('@codemirror/autocomplete').CompletionContext) => {
            const word = context.matchBefore(/[\w$]*/)
            if (!word || (!context.explicit && !word.text)) return null
            return { from: word.from, options: props.names ?? [] }
          } }),
        ]),
        EditorView.updateListener.of(update => {
          if (update.docChanged && !props.readonly && !update.transactions.some(t => t.annotation(Transaction.remote))) {
            model.value = update.state.doc.toString()
          }
        }),
      ],
    })
    if (props.expanded) editor.focus()
  } catch {
    failed.value = true
  }
})
watch(model, text => {
  if (editor && editor.state.doc.toString() !== text) {
    editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: text }, annotations: Transaction.remote.of(true) })
  }
})
onBeforeUnmount(() => editor?.destroy())
function insert(value: string) {
  if (props.readonly) return
  if (editor) {
    editor.dispatch(editor.state.replaceSelection(value), {
      scrollIntoView: true, userEvent: 'input.complete', annotations: isolateHistory.of('full'),
    })
    editor.focus()
  } else if (fallback.value) {
    fallback.value.setRangeText(value, fallback.value.selectionStart, fallback.value.selectionEnd, 'end')
    model.value = fallback.value.value
    fallback.value.focus()
  }
}
defineExpose({ insert })
</script>

<template>
  <textarea
    v-if="failed"
    :id="inputId"
    ref="fallback"
    v-model="model"
    :aria-label="label"
    :required="required"
    :placeholder="example"
    :readonly="readonly"
    class="min-h-32 w-full flex-1 border p-2 font-mono"
  />
  <div
    v-else
    ref="host"
    class="min-w-0 overflow-hidden rounded-md border bg-background text-xs"
    :class="expanded ? 'min-h-0 flex-1 [&_.cm-editor]:h-full' : '[&_.cm-content]:min-h-32 [&_.cm-scroller]:max-h-96'"
  />
</template>
