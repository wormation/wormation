<script setup lang="ts">
import { computed, nextTick, ref, useTemplateRef, watch } from 'vue'
import { useStorage } from '@vueuse/core'
import { EditorContent, useEditor } from '@tiptap/vue-3'
import StarterKit from '@tiptap/starter-kit'
import TaskList from '@tiptap/extension-task-list'
import TaskItem from '@tiptap/extension-task-item'
import { Markdown } from '@tiptap/markdown'
import { Placeholder } from '@tiptap/extensions'
import { Bold, Code, CodeXml, Italic, Link, List, ListChecks, ListOrdered, Minus, Quote, Strikethrough } from '@lucide/vue'
import { PopoverRoot, PopoverTrigger, PopoverContent, PopoverPortal } from 'reka-ui'
import SegmentedControl from '@/components/SegmentedControl.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { safeLink } from '@/lib/markdown'

const props = defineProps<{ text: string; readonly?: boolean; label: string; modeKey: string; placeholder: string }>()
const emit = defineEmits<{ 'update:text': [text: string]; flush: [] }>()
const mode = useStorage(props.modeKey, 'rich')
const rich = computed(() => mode.value !== 'markdown')
const source = useTemplateRef<HTMLTextAreaElement>('source')
const encoder = new TextEncoder()
const maxBytes = 32_768
const bytes = computed(() => encoder.encode(props.text).length)
const tooLong = ref(false)

// Keep raw tags literal when importing Markdown into ProseMirror. Code is already literal.
function literalTags(text: string) {
  return text.replace(/(`+)[\s\S]*?\1|</g, token => token === '<' ? '&lt;' : token)
}

let lastRichText = props.text
const editor = useEditor({
  extensions: [
    StarterKit.configure({
      trailingNode: false,
      heading: { levels: [1, 2, 3] },
      link: { openOnClick: false, isAllowedUri: safeLink, HTMLAttributes: { target: '_blank', rel: 'noopener noreferrer' } },
    }),
    TaskList, TaskItem.configure({ nested: true }), Placeholder.configure({ placeholder: props.placeholder }), Markdown,
  ],
  editable: !props.readonly,
  content: literalTags(lastRichText),
  contentType: 'markdown',
  editorProps: { attributes: { 'aria-label': `${props.label} rich text`, role: 'textbox', 'aria-multiline': 'true' } },
  onBlur: () => emit('flush'),
  onUpdate({ editor }) {
    if (props.readonly) return
    const text = editor.getMarkdown()
    tooLong.value = encoder.encode(text).length > maxBytes
    if (tooLong.value) {
      editor.commands.setContent(literalTags(lastRichText), { contentType: 'markdown', emitUpdate: false })
      return
    }
    lastRichText = text
    emit('update:text', text)
  },
})
watch(() => props.readonly, value => editor.value?.setEditable(!value, false))
watch(mode, () => emit('flush'))
watch([rich, () => props.text, editor], ([active, text, instance]) => {
  if (!active || !instance || text === lastRichText) return
  lastRichText = text
  instance.commands.setContent(literalTags(text), { contentType: 'markdown', emitUpdate: false })
})

function markdown(text: string) {
  tooLong.value = encoder.encode(text).length > maxBytes
  if (tooLong.value) {
    if (source.value) source.value.value = props.text
    return
  }
  emit('update:text', text)
}

function wrap(before: string, after = '', block = false) {
  const el = source.value
  if (!el || props.readonly) return
  const start = block ? el.value.lastIndexOf('\n', el.selectionStart - 1) + 1 : el.selectionStart
  const end = el.selectionEnd
  const selected = el.value.slice(start, end)
  const body = block ? selected.replace(/^(?:#{1,3} |[-*] (?:\[[ x]\] )?|\d+\. |> )?/gm, before) : before + selected
  markdown(el.value.slice(0, start) + body + after + el.value.slice(end))
  void nextTick(() => {
    el.focus()
    el.setSelectionRange(start + before.length, start + body.length)
  })
}

const actions = [
  { label: 'Bold', icon: Bold, mark: 'bold', syntax: '**', run: () => editor.value?.chain().focus().toggleBold().run() },
  { label: 'Italic', icon: Italic, mark: 'italic', syntax: '*', run: () => editor.value?.chain().focus().toggleItalic().run() },
  { label: 'Strikethrough', icon: Strikethrough, mark: 'strike', syntax: '~~', run: () => editor.value?.chain().focus().toggleStrike().run() },
  { label: 'Inline code', icon: Code, mark: 'code', syntax: '`', run: () => editor.value?.chain().focus().toggleCode().run() },
  { label: 'Bullet list', icon: List, mark: 'bulletList', syntax: '- ', block: true, run: () => editor.value?.chain().focus().toggleBulletList().run() },
  { label: 'Ordered list', icon: ListOrdered, mark: 'orderedList', syntax: '1. ', block: true, run: () => editor.value?.chain().focus().toggleOrderedList().run() },
  { label: 'Checklist', icon: ListChecks, mark: 'taskList', syntax: '- [ ] ', block: true, run: () => editor.value?.chain().focus().toggleTaskList().run() },
  { label: 'Blockquote', icon: Quote, mark: 'blockquote', syntax: '> ', block: true, run: () => editor.value?.chain().focus().toggleBlockquote().run() },
  { label: 'Code block', icon: CodeXml, mark: 'codeBlock', syntax: '```\n', end: '\n```', run: () => editor.value?.chain().focus().toggleCodeBlock().run() },
  { label: 'Horizontal rule', icon: Minus, mark: 'horizontalRule', syntax: '\n\n---\n\n', end: '', run: () => editor.value?.chain().focus().setHorizontalRule().run() },
]
function heading(event: Event) {
  if (!(event.target instanceof HTMLSelectElement)) return
  const level = Number(event.target.value)
  if (!rich.value) wrap(level ? `${'#'.repeat(level)} ` : '', '', true)
  else if (level === 1 || level === 2 || level === 3) editor.value?.chain().focus().setHeading({ level }).run()
  else editor.value?.chain().focus().setParagraph().run()
}
function editorKey(event: KeyboardEvent) {
  const command = event.metaKey || event.ctrlKey
  const key = event.key.toLowerCase()
  if ((command && key === 's') || key === 'escape') return
  event.stopPropagation()
  if (props.readonly || rich.value || !command || event.altKey || event.isComposing) return
  const delimiter = event.shiftKey ? (key === 'x' ? '~~' : '') : ({ b: '**', i: '*', e: '`' }[key])
  if (delimiter) {
    event.preventDefault()
    wrap(delimiter, delimiter)
  }
}
const linkOpen = ref(false)
const href = ref('')
watch(linkOpen, open => {
  if (!open) return
  const url: unknown = editor.value?.getAttributes('link').href
  href.value = rich.value && typeof url === 'string' ? url : ''
})
function link(remove = false) {
  if (props.readonly || (!remove && !safeLink(href.value))) return
  if (!rich.value) wrap('[', `](${href.value})`)
  else {
    const chain = editor.value?.chain().focus().extendMarkRange('link')
    if (remove) chain?.unsetLink().run()
    else chain?.setLink({ href: href.value }).run()
  }
  linkOpen.value = false
}
</script>

<template>
  <div
    class="space-y-3 text-sm"
    @keydown="editorKey"
  >
    <SegmentedControl
      v-model="mode"
      :options="[{ label: 'Rich text', value: 'rich' }, { label: 'Markdown', value: 'markdown' }]"
    />
    <div class="overflow-hidden rounded-md border">
      <div
        v-if="!readonly"
        role="toolbar"
        :aria-label="`Format ${label.toLowerCase()}`"
        class="flex flex-wrap items-center gap-0.5 border-b bg-muted/40 p-1"
      >
        <select
          aria-label="Heading"
          class="h-7 rounded bg-card text-xs"
          :value="[1,2,3].find(level => rich && editor?.isActive('heading', { level })) ?? 0"
          @change="heading"
        >
          <option value="0">
            Paragraph
          </option>
          <option
            v-for="level in [1,2,3]"
            :key="level"
            :value="level"
          >
            Heading {{ level }}
          </option>
        </select>
        <button
          v-for="action in actions"
          :key="action.mark"
          type="button"
          class="rounded p-1.5 hover:bg-accent aria-pressed:bg-secondary"
          :aria-label="action.label"
          :title="action.label"
          :aria-pressed="rich && editor?.isActive(action.mark)"
          @mousedown.prevent
          @click="rich ? action.run() : wrap(action.syntax, action.block ? '' : action.end ?? action.syntax, action.block)"
        >
          <component
            :is="action.icon"
            class="size-4"
          />
        </button>
        <PopoverRoot v-model:open="linkOpen">
          <PopoverTrigger
            class="rounded p-1.5 hover:bg-accent"
            aria-label="Link"
            title="Link"
          >
            <Link class="size-4" />
          </PopoverTrigger>
          <PopoverPortal>
            <PopoverContent
              class="z-50 space-y-2 rounded-md border bg-popover p-3 text-popover-foreground shadow-md"
              @keydown.stop
            >
              <Input
                v-model="href"
                aria-label="Link URL"
                placeholder="https:// or mailto:"
                @keydown.enter.prevent="link()"
              />
              <Button
                size="sm"
                :disabled="!safeLink(href)"
                @click="link()"
              >
                Apply link
              </Button>
              <Button
                v-if="rich && editor?.isActive('link')"
                size="sm"
                variant="ghost"
                @click="link(true)"
              >
                Remove link
              </Button>
            </PopoverContent>
          </PopoverPortal>
        </PopoverRoot>
      </div>
      <EditorContent
        v-show="rich"
        class="note-prose"
        :editor="editor"
      />
      <textarea
        v-if="!rich"
        ref="source"
        :aria-label="`${label} Markdown`"
        class="block min-h-44 w-full field-sizing-content p-3 font-mono text-sm focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
        :readonly="readonly"
        :value="text"
        @input="source && markdown(source.value)"
        @blur="emit('flush')"
      />
    </div>
    <p
      v-if="tooLong || bytes > 30000"
      role="status"
      class="text-destructive"
    >
      {{ tooLong ? 'Change exceeds 32 KiB. ' : '' }}{{ bytes }} / {{ maxBytes }} bytes
    </p>
  </div>
</template>

<style scoped>
:deep(.tiptap) { min-height: 11rem; padding: .75rem; overflow-wrap: anywhere; }
:deep(.tiptap:focus) { outline: 2px solid var(--ring); outline-offset: -2px; }
:deep(.tiptap p.is-editor-empty:first-child::before) { content: attr(data-placeholder); color: var(--muted-foreground); float: left; height: 0; pointer-events: none; }
</style>
