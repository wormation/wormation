<script setup lang="ts">
import { X } from '@lucide/vue'
import { watch } from 'vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { Button } from '@/components/ui/button'

defineProps<{ title: string; description: string; ownHeader?: boolean }>()
const open = defineModel<boolean>('open', { required: true })
let opener: HTMLElement | undefined
watch(open, visible => {
  if (visible && document.activeElement instanceof HTMLElement) opener = document.activeElement
}, { flush: 'sync' })
function escape(event: KeyboardEvent) {
  // CodeMirror also binds Escape when no completion is open (e.g. to
  // simplify a selection). Handle that case before its keymap consumes it.
  // Open panels, extra cursors and snippet fields use Escape themselves.
  if (event.isComposing || !(event.target instanceof Element)) return
  const editor = event.target.closest('.cm-editor')
  if (!editor || editor.querySelector('.cm-tooltip-autocomplete, .cm-panel, .cm-cursor-secondary, .cm-snippetField')) return
  event.stopPropagation()
  event.preventDefault()
  open.value = false
}
function shortcuts(event: KeyboardEvent) {
  if (event.key === 'Escape') return
  event.stopPropagation()
  if ((event.ctrlKey || event.metaKey) && ['s', 'enter'].includes(event.key.toLowerCase())) event.preventDefault()
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent
      data-node-editor
      :show-close-button="false"
      class="flex h-dvh w-screen max-w-none flex-col gap-0 overflow-hidden rounded-none p-0 sm:h-[96dvh] sm:w-[98vw] sm:max-w-[98vw] sm:rounded-lg"
      @interact-outside.prevent
      @close-auto-focus.prevent="opener?.focus({ preventScroll: true })"
      @keydown.esc.capture="escape"
      @keydown="shortcuts"
    >
      <header :class="ownHeader ? 'sr-only' : 'flex max-h-[28dvh] shrink-0 flex-wrap items-center gap-2 overflow-auto border-b p-3'">
        <div class="min-w-0 flex-1">
          <DialogTitle>{{ title }}</DialogTitle>
          <DialogDescription class="wrap-anywhere">
            {{ description }}
          </DialogDescription>
        </div>
        <slot name="toolbar" />
        <Button
          v-if="!ownHeader"
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label="Close editor"
          @click="open = false"
        >
          <X />
        </Button>
      </header>
      <div class="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
        <slot />
      </div>
      <footer
        v-if="$slots.actions"
        class="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t p-3"
      >
        <slot name="actions" />
      </footer>
    </DialogContent>
  </Dialog>
</template>

<style>
/* Keep the inspector behind the portal from widening a narrow viewport. */
body:has([data-node-editor]) #app {
  max-width: 100vw;
  overflow: clip;
}
</style>
