<script setup lang="ts">
import { computed } from 'vue'
import { renderMarkdown } from '@/lib/markdown'

const props = defineProps<{ text: string }>()
const html = computed(() => renderMarkdown(props.text, true))
</script>

<template>
  <div class="note-prose min-w-0 wrap-anywhere">
    <p
      v-if="html === null"
      class="whitespace-pre-wrap"
    >
      {{ text }}
    </p>
    <!-- eslint-disable vue/no-v-html -- allowlisted by renderMarkdown -->
    <div
      v-else
      v-html="html"
    />
    <!-- eslint-enable vue/no-v-html -->
  </div>
</template>

<style>
.note-prose :is(h1,h2,h3) { font-weight: 650; line-height: 1.25; margin-bottom: .35em; }
.note-prose h1 { font-size: 1.6em; }
.note-prose h2 { font-size: 1.35em; }
.note-prose h3 { font-size: 1.15em; }
.note-prose :is(ul,ol) { padding-left: 1.35em; list-style: disc; }
.note-prose ol { list-style: decimal; }
.note-prose li:has(> input), .note-prose li[data-type=taskItem] { list-style: none; margin-left: -1.3em; }
.note-prose li[data-type=taskItem] { display: flex; gap: .4em; }
.note-prose blockquote { padding-left: .65em; border-left: 3px solid currentColor; }
.note-prose code { background: var(--note-code-bg,var(--muted)); padding: .08em .25em; border-radius: .2em; }
.note-prose pre { white-space: pre-wrap; }
.note-prose a { color: inherit; text-decoration: underline; }
.note-prose hr { margin-block: .6em; }
.note-prose p + p { margin-top: .45em; }
</style>
