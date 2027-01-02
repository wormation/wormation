<script setup lang="ts">
import { StickyNote } from '@lucide/vue'
import { stickyNote } from './stickyNote'
import type { Attachment } from './descriptionLayout'
import NoteBody from './NoteBody.vue'

defineProps<{ placement?: Attachment; text: string; name: string }>()
defineEmits<{ open: [] }>()
const tint = stickyNote({}).style
</script>

<template>
  <template v-if="placement">
    <svg
      class="pointer-events-none absolute top-0 left-0 size-px overflow-visible text-muted-foreground"
      aria-hidden="true"
    >
      <line
        v-bind="placement.line"
        stroke="currentColor"
        stroke-width="1.5"
        stroke-dasharray="4 4"
      />
    </svg>
    <div
      role="note"
      data-node-description
      class="attachment nodrag nopan absolute flex flex-col gap-1 rounded-xl border p-2 text-foreground shadow-sm"
      :style="{ ...tint, left: `${placement.x}px`, top: `${placement.y}px`, width: `${placement.width}px`, height: `${placement.height}px` }"
      :aria-label="`Attached description for ${name}`"
      @click.stop
      @dblclick.stop
      @keydown.stop
      @contextmenu.stop
    >
      <button
        type="button"
        class="flex items-center gap-1.5 rounded px-1 text-xs font-semibold hover:underline focus-visible:ring-2 focus-visible:ring-ring"
        :aria-label="`Open description for ${name}`"
        @click="$emit('open')"
      >
        <StickyNote
          class="size-4"
          aria-hidden="true"
        />
        Open description
      </button>
      <NoteBody
        :text="text"
        :selected="false"
        font-size="sm"
      />
    </div>
  </template>
</template>

<style scoped>
.attachment {
  background: color-mix(in srgb, var(--note-tint) 20%, var(--card));
  border-color: color-mix(in srgb, var(--foreground) 36%, var(--card));
}
</style>
