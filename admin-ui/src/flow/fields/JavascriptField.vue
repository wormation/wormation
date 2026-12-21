<script setup lang="ts">
import { autocompletion, closeCompletion } from '@codemirror/autocomplete'
import { defaultKeymap, history, historyKeymap } from '@codemirror/commands'
import { javascript } from '@codemirror/lang-javascript'
import { bracketMatching } from '@codemirror/language'
import { EditorView, keymap } from '@codemirror/view'
import { EditorState } from '@codemirror/state'
import { computed, inject, onMounted, onUnmounted, ref, watch } from 'vue'

import { Button } from '@/components/ui/button'
import { DATA_FIELD, dataFields, expressionInputPage } from '../dataMapping'
import { codeAppearance } from './codeAppearance'
import { javascriptCompletion } from './javascriptCompletion'

const props = defineProps<{ inputId: string; nodeId: string; mode: 'all' | 'each' | 'dynamic'; readonly?: boolean; expanded?: boolean }>()
const model = defineModel<string>({ default: '' })
const element = ref<HTMLElement>()
let editor: EditorView | undefined
const input = inject(expressionInputPage, undefined)
const sample = computed(() => input?.value?.nodeId === props.nodeId ? input.value : undefined)
const fields = computed(() => dataFields(sample.value?.items ?? [], false, ''))
const each = computed(() => props.mode === 'each')
const starter = computed(() => each.value ? 'return $json;' : 'return items;')
const canReset = computed(() => !props.readonly && props.mode !== 'dynamic' && (!model.value.trim()
  || model.value.trim() === (each.value ? 'return items;' : 'return $json;')))

function useStarter() {
  if (!editor || !canReset.value) return
  editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: starter.value },
    selection: { anchor: starter.value.length }, userEvent: 'input' })
  editor.focus()
}

watch([() => props.mode, sample], () => { if (editor) closeCompletion(editor) })

onMounted(() => {
  editor = new EditorView({
    doc: model.value,
    parent: element.value,
    extensions: [
      javascript(), history(), bracketMatching(), codeAppearance,
      keymap.of(props.readonly ? [] : [...defaultKeymap, ...historyKeymap]),
      autocompletion({ override: [ctx => javascriptCompletion(ctx, each.value, fields.value)] }),
      EditorView.domEventHandlers({
        drop(event) {
          // The mapping pane's text fallback contains expression braces, not JavaScript.
          if (!event.dataTransfer?.types.includes(DATA_FIELD)) return false
          event.preventDefault()
          return true
        },
      }),
      EditorState.readOnly.of(!!props.readonly),
      EditorView.editable.of(!props.readonly),
      EditorView.contentAttributes.of({ id: props.inputId, 'aria-label': 'JavaScript', 'aria-describedby': `${props.inputId}-help` }),
      EditorView.lineWrapping,
      EditorView.updateListener.of((update) => {
        if (update.docChanged && update.state.doc.toString() !== model.value) model.value = update.state.doc.toString()
      }),
    ],
  })
  if (props.expanded) editor.focus()
})

watch(model, (source) => {
  if (editor && source !== editor.state.doc.toString()) {
    editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: source } })
  }
})
onUnmounted(() => editor?.destroy())
</script>

<template>
  <div
    :id="`${inputId}-help`"
    class="grid min-w-0 gap-1 text-xs leading-relaxed text-muted-foreground wrap-anywhere"
    :class="{ 'max-h-[28dvh] overflow-auto px-3 py-2': expanded }"
  >
    <template v-if="mode === 'dynamic'">
      <p><strong class="text-foreground">Mode from expression</strong> · Return an array for All items or one object for Each item. Only Each item supplies <code>$json</code> and <code>$index</code>.</p>
      <code class="text-foreground">return $index === undefined ? items : $json;</code>
    </template>
    <template v-else-if="each">
      <p><strong class="text-foreground">Each item</strong> · Return one object per call. <code>$json</code> is the current item, <code>$index</code> starts at 0 and <code>items</code> holds all inputs.</p>
      <code class="text-foreground">return { id: $json.bookmark_id, index: $index };</code>
    </template>
    <template v-else>
      <p><strong class="text-foreground">All items</strong> · Runs once. <code>items</code> is the array of input objects. Check <code>items.length</code> and read the first ID with <code>items[0].bookmark_id</code>. Return an array of objects or <code>[]</code>.</p>
      <code class="text-foreground">return items.map(item =&gt; ({ id: item.bookmark_id }));</code>
    </template>
    <div
      v-if="mode !== 'dynamic'"
      class="flex flex-wrap items-center gap-x-2"
    >
      <span>Pass through: <code>{{ starter }}</code></span>
      <Button
        v-if="canReset"
        type="button"
        size="sm"
        variant="outline"
        @click="useStarter"
      >
        Use starter
      </Button>
    </div>
    <p v-if="sample">
      Suggestions: {{ sample.label }}, items {{ sample.offset + 1 }}–{{ sample.offset + sample.items.length }} on this page. Press Ctrl+Space after <code>{{ each ? '$json.' : 'items[0].' }}</code>
    </p>
    <p v-else-if="!readonly">
      Use Load input to see field suggestions.
    </p>
  </div>
  <div
    ref="element"
    class="min-w-0 overflow-hidden rounded-md border bg-background text-xs"
    :class="expanded ? 'min-h-0 flex-1 [&_.cm-editor]:h-full' : '[&_.cm-content]:min-h-32 [&_.cm-scroller]:max-h-96'"
  />
  <p
    v-if="!readonly"
    class="text-xs text-muted-foreground"
    :class="{ 'px-3 py-2': expanded }"
  >
    Test this node runs the script with the available input and can make allowed HTTP requests.
  </p>
</template>
