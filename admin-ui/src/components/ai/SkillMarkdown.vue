<script setup lang="ts">
import { defaultKeymap, historyKeymap } from '@codemirror/commands'
import { EditorView, keymap } from '@codemirror/view'
import { onBeforeUnmount, onMounted, useTemplateRef, watch } from 'vue'
import { codeEditor } from '@/flow/fields/codeEditor'

const text = defineModel<string>({ required: true })
const props = defineProps<{ readonly: boolean }>()
const parent = useTemplateRef<HTMLDivElement>('parent')
let view: EditorView | undefined
onMounted(() => {
  if (!parent.value) return
  view = new EditorView({
    parent: parent.value, doc: text.value,
    extensions: [
      ...codeEditor(props.readonly), keymap.of([...historyKeymap, ...defaultKeymap]),
      EditorView.contentAttributes.of({ 'aria-label': 'Instructions', role: 'textbox', 'aria-multiline': 'true', tabindex: '0' }),
      EditorView.theme({ '&': { minHeight: '18rem', maxHeight: '55vh' }, '.cm-scroller': { overflow: 'auto' } }),
      EditorView.updateListener.of(update => {
        if (update.docChanged) text.value = update.state.doc.toString()
      }),
    ],
  })
})
watch(text, value => {
  if (view && value !== view.state.doc.toString()) view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: value } })
})
onBeforeUnmount(() => view?.destroy())
</script>

<template>
  <div
    ref="parent"
    class="overflow-hidden rounded-md border text-sm"
  />
</template>
