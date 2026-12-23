<script setup lang="ts">
import { defaultKeymap, historyKeymap } from '@codemirror/commands'
import { json as jsonLanguage, jsonParseLinter } from '@codemirror/lang-json'
import { foldGutter, foldKeymap } from '@codemirror/language'
import { linter, lintGutter } from '@codemirror/lint'
import { search, searchKeymap } from '@codemirror/search'
import { Transaction } from '@codemirror/state'
import { EditorView, keymap } from '@codemirror/view'
import { onBeforeUnmount, onMounted, useTemplateRef, watch } from 'vue'

import { codeEditor } from '@/flow/fields/codeEditor'

const props = defineProps<{ label: string; id?: string; json?: boolean; readonly?: boolean; expanded?: boolean }>()
const emit = defineEmits<{ save: [] }>()
const model = defineModel<string>({ required: true })
const host = useTemplateRef('host')
let view: EditorView | undefined

function lintJson(editor: EditorView) {
  return editor.state.doc.toString().trim() ? jsonParseLinter()(editor) : []
}

onMounted(() => {
  if (!host.value) return
  view = new EditorView({
    parent: host.value,
    doc: model.value,
    extensions: [
      // Before the default keymap, which inserts a blank line on Mod-Enter.
      keymap.of([{ key: 'Mod-Enter', run: () => { emit('save'); return true } }]),
      ...codeEditor(!!props.readonly),
      ...(props.json ? [jsonLanguage(), foldGutter(), keymap.of(foldKeymap)] : []),
      ...(props.json && !props.readonly ? [linter(lintJson), lintGutter()] : []),
      ...(props.expanded ? [search({ top: true }), keymap.of(searchKeymap)] : []),
      keymap.of([...defaultKeymap, ...historyKeymap]),
      EditorView.contentAttributes.of({
        ...(props.id ? { id: props.id } : {}),
        'aria-label': props.label, 'aria-readonly': String(!!props.readonly), tabindex: '0',
      }),
      EditorView.updateListener.of((update) => {
        if (update.docChanged && !update.transactions.some((change) => change.annotation(Transaction.remote))) {
          model.value = update.state.doc.toString()
        }
      }),
    ],
  })
  if (props.expanded) view.focus()
})

watch(model, (text) => {
  if (!view || view.state.doc.toString() === text) return
  view.dispatch({
    changes: { from: 0, to: view.state.doc.length, insert: text },
    annotations: Transaction.remote.of(true),
  })
})
onBeforeUnmount(() => view?.destroy())
defineExpose({ focus: () => view?.focus() })
</script>

<template>
  <div
    ref="host"
    class="min-w-0 overflow-hidden bg-background text-xs"
    :class="expanded ? 'min-h-0 flex-1 [&_.cm-editor]:h-full' : 'rounded-md border [&_.cm-content]:min-h-16 [&_.cm-scroller]:max-h-80'"
  />
</template>
