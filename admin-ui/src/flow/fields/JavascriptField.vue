<script setup lang="ts">
import { BookOpen, ChevronDown, Sparkles } from '@lucide/vue'
import type { EditorView } from '@codemirror/view'
import { DropdownMenuContent, DropdownMenuItem, DropdownMenuPortal, DropdownMenuRoot, DropdownMenuTrigger } from 'reka-ui'
import { computed, defineAsyncComponent, inject, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'

import { Button } from '@/components/ui/button'
import { guideHref } from '@/help/topics'
import { dataFields, expressionInputPage } from '../dataMapping'
import contract from './codeContract.json'
import type { CodeMode } from './codeScope'
import { formatJavascript } from './javascriptFormat'
import { MAX_SOURCE_BYTES, sourceBytes } from './javascriptSource'

const CodeAssistant = defineAsyncComponent(() => import('./CodeAssistant.vue'))
const props = defineProps<{
  inputId: string; nodeId: string; mode: CodeMode; readonly?: boolean; expanded?: boolean
  /** Focus this line once the editor is ready. */
  line?: number
  /** The error of the last test of this script. */
  error?: string
}>()
const emit = defineEmits<{ 'switch-mode': [mode: 'all' | 'each']; 'line-shown': [] }>()
const model = defineModel<string>({ default: '' })
const element = ref<HTMLElement>()
const failed = ref(false)
const reference = ref(false)
const assistant = ref(false)
const editor = shallowRef<EditorView>()
const tools = shallowRef<typeof import('./javascriptEditor')>()

const input = inject(expressionInputPage, undefined)
const sample = computed(() => input?.value?.nodeId === props.nodeId ? input.value : undefined)
const fields = computed(() => dataFields(sample.value?.items ?? [], false, ''))
const examples = computed(() => contract.examples.filter(({ mode }) => mode === props.mode))
const names = computed(() => [
  { name: 'items', text: 'All input items, as an array of objects.' },
  ...(props.mode === 'all' ? [] : [
    { name: '$json', text: `The current item.${props.mode === 'dynamic' ? ' Each item only.' : ''}` },
    { name: '$index', text: `Position of the current item, from 0.${props.mode === 'dynamic' ? ' Each item only.' : ''}` },
  ]),
  { name: 'fetch(url)', text: 'GET request to an allowed host. Returns { status, body } directly, without await.' },
  { name: 'expr(name, ...args)', text: 'Calls a Wormation expression function.' },
])
const bytes = computed(() => sourceBytes(model.value))
const formatting = ref(false)
const formatError = ref('')
let formatRequest = 0

function resetFormat() {
  formatRequest++
  formatting.value = false
  formatError.value = ''
}

async function formatCode() {
  const view = editor.value
  if (!view || props.readonly || formatting.value) return
  const source = view.state.doc.toString()
  if (!source.trim()) return
  const request = ++formatRequest
  formatting.value = true
  formatError.value = ''
  const result = await formatJavascript(source, view.state.selection.main.head)
  if (request !== formatRequest) return
  formatting.value = false
  if ('error' in result) formatError.value = result.error
  else if (result.source === source) view.focus()
  else tools.value?.replaceScript(view, result.source, result.cursor)
}

function useStarter() {
  const example = examples.value[0]
  if (example) insert(example)
}
function insert({ label, code }: { label: string; code: string }) {
  if (editor.value && !props.readonly) tools.value?.insertExample(editor.value, label, code)
}
function useScript(source: string) {
  if (props.readonly) return
  if (editor.value) tools.value?.replaceScript(editor.value, source)
  else model.value = source
}
function focusChosen(event: Event) {
  // Continue in the editor after choosing an example.
  if (!chosen) return
  chosen = false
  event.preventDefault()
  editor.value?.focus()
}
let chosen = false

function showLine() {
  if (props.line === undefined || !editor.value) return
  tools.value?.goToLine(editor.value, props.line)
  emit('line-shown')
}

onMounted(async () => {
  try {
    tools.value = await import('./javascriptEditor')
    if (!element.value) return
    editor.value = tools.value.createJavascriptEditor({
      parent: element.value,
      doc: model.value,
      inputId: props.inputId,
      readonly: !!props.readonly,
      expanded: !!props.expanded,
      context: () => ({ mode: props.mode, fields: fields.value }),
      actions: { switchMode: mode => { emit('switch-mode', mode) }, useStarter },
      change: (source) => {
        resetFormat()
        model.value = source
      },
    })
    if (props.expanded) editor.value.focus()
    showLine()
  } catch {
    failed.value = true
  }
})
// Reloading the same input must not close open suggestions.
const fieldKey = computed(() => JSON.stringify(fields.value.map(({ path, type }) => [path, type])))
watch([() => props.mode, () => props.nodeId, fieldKey], () => { if (editor.value) tools.value?.refreshContext(editor.value) }, { flush: 'post' })
watch([model, () => props.nodeId, () => props.mode, () => props.readonly], resetFormat, { flush: 'sync' })
watch(model, (source) => { if (editor.value) tools.value?.setSource(editor.value, source) })
watch(() => props.line, showLine)
onBeforeUnmount(() => {
  resetFormat()
  editor.value?.destroy()
})
</script>

<template>
  <div
    class="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs"
    :class="{ 'px-3 py-2': expanded }"
  >
    <p
      :id="`${inputId}-help`"
      class="min-w-0 flex-1 basis-56 text-muted-foreground wrap-anywhere"
    >
      <template v-if="mode === 'dynamic'">
        Mode is decided at run time · handle both cases
      </template>
      <template v-else-if="mode === 'each'">
        Runs once per item · <code class="text-foreground">$json</code> is the current item · return one object
      </template>
      <template v-else>
        Runs once · <code class="text-foreground">items</code> is an array · return an array of objects
      </template>
    </p>
    <div class="flex flex-wrap items-center gap-1">
      <DropdownMenuRoot v-if="!readonly && !failed">
        <DropdownMenuTrigger as-child>
          <Button
            type="button"
            size="sm"
            variant="outline"
          >
            Examples <ChevronDown />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuPortal>
          <DropdownMenuContent
            align="end"
            :side-offset="4"
            :collision-padding="8"
            class="z-50 max-h-(--reka-dropdown-menu-content-available-height) max-w-[min(28rem,90vw)] overflow-y-auto rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md"
            @close-auto-focus="focusChosen"
          >
            <DropdownMenuItem
              v-for="example in examples"
              :key="example.label"
              class="cursor-default rounded-sm px-2 py-1.5 outline-none data-highlighted:bg-accent"
              @select="chosen = true; insert(example)"
            >
              <span class="block font-medium">{{ example.label }}</span>
              <code class="block text-xs text-muted-foreground wrap-anywhere">{{ example.code }}</code>
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenuPortal>
      </DropdownMenuRoot>
      <Button
        v-if="!readonly && !failed"
        type="button"
        size="sm"
        variant="outline"
        :disabled="!editor || !model.trim() || formatting"
        :aria-busy="formatting"
        @click="formatCode"
      >
        Format code
      </Button>
      <Button
        v-if="!readonly"
        type="button"
        size="sm"
        variant="outline"
        :aria-expanded="assistant"
        :aria-controls="`${inputId}-assistant`"
        @click="assistant = !assistant"
      >
        <Sparkles /> AI Assistant
      </Button>
      <Button
        type="button"
        size="sm"
        variant="ghost"
        :aria-expanded="reference"
        :aria-controls="`${inputId}-reference`"
        @click="reference = !reference"
      >
        <BookOpen /> Reference
      </Button>
    </div>
  </div>
  <p
    v-if="formatError"
    role="alert"
    class="text-xs text-destructive"
    :class="{ 'mx-3 mb-2': expanded }"
  >
    {{ formatError }}
  </p>
  <div
    v-if="reference"
    :id="`${inputId}-reference`"
    class="min-w-0 space-y-2 rounded-md border bg-muted/40 p-3 text-xs wrap-anywhere"
    :class="{ 'mx-3 mb-2 max-h-[35dvh] shrink-0 overflow-auto': expanded }"
    role="region"
    aria-label="Code reference"
  >
    <dl class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1">
      <template
        v-for="{ name, text } in names"
        :key="name"
      >
        <dt><code>{{ name }}</code></dt>
        <dd class="text-muted-foreground">
          {{ text }}
        </dd>
      </template>
    </dl>
    <p class="text-muted-foreground">
      The script runs in a sandbox without packages, files, timers or <code>console</code>. Limits: 64 KiB source and 100,000 iterations per loop. Test this node runs the script and can make allowed HTTP requests.
    </p>
    <p class="text-muted-foreground">
      <kbd>Ctrl+Space</kbd> suggestions · <kbd>Ctrl/⌘+F</kbd> find and replace · <kbd>F8</kbd> next problem · <kbd>Ctrl/⌘+Shift+M</kbd> all problems · <kbd>Ctrl/⌘+/</kbd> comment
      <template v-if="expanded">
        · <kbd>Tab</kbd> indents, <kbd>Ctrl+M</kbd> (Mac: <kbd>⇧⌥M</kbd>) lets it move focus instead
      </template>
    </p>
    <a
      :href="guideHref({ topic: 'flow', section: 'code-node' })"
      target="_blank"
      rel="noopener"
      class="underline underline-offset-2"
    >Open the Code node guide</a>
  </div>
  <CodeAssistant
    v-if="assistant && !readonly"
    :id="`${inputId}-assistant`"
    :class="{ 'mx-3 mb-2 max-h-[45dvh] shrink-0 overflow-auto': expanded }"
    :node-id="nodeId"
    :source="model"
    :mode="mode"
    :fields="fields"
    :error="error"
    @use="useScript"
  />
  <textarea
    v-if="failed"
    :id="inputId"
    v-model="model"
    aria-label="JavaScript"
    :aria-describedby="`${inputId}-help`"
    :readonly="readonly"
    class="min-h-32 w-full flex-1 border p-2 font-mono text-xs"
  />
  <div
    v-else
    ref="element"
    class="min-w-0 overflow-hidden rounded-md border bg-background text-xs"
    :class="expanded ? 'min-h-0 flex-1 [&_.cm-editor]:h-full' : '[&_.cm-scroller]:max-h-96'"
  />
  <p
    v-if="!readonly"
    class="flex flex-wrap justify-between gap-x-3 text-xs text-muted-foreground"
    :class="{ 'px-3 py-2': expanded }"
  >
    <span v-if="sample">Fields from {{ sample.label }}</span>
    <span v-else>Load input to get field suggestions.</span>
    <span
      v-if="bytes > MAX_SOURCE_BYTES * 0.9"
      :class="{ 'text-destructive': bytes > MAX_SOURCE_BYTES }"
    >{{ (bytes / 1024).toFixed(1) }} of 64 KiB</span>
  </p>
</template>
