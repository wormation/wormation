<script setup lang="ts">
import { diffLines } from 'diff'
import { computed } from 'vue'

const props = defineProps<{ before: string; after: string }>()
const changes = computed(() => diffLines(props.before, props.after, { maxEditLength: 1000 }) ?? [
  { removed: true, added: false, value: props.before },
  { added: true, removed: false, value: props.after },
])
</script>

<template>
  <p
    v-if="before === after"
    class="text-muted-foreground"
  >
    No changes.
  </p>
  <pre
    v-else
    class="max-h-96 overflow-auto rounded-md border text-sm whitespace-pre-wrap wrap-anywhere"
  ><span
    v-for="(change, i) in changes"
    :key="i"
    class="block px-3"
    :class="change.added ? 'bg-success/15' : change.removed ? 'bg-destructive/15' : 'text-muted-foreground'"
  >{{ change.added ? '+ ' : change.removed ? '− ' : '  ' }}{{ change.value }}</span></pre>
</template>
