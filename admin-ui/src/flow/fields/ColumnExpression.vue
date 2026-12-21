<script setup lang="ts">
import { defineAsyncComponent, ref } from 'vue'
import type { TemporalTarget } from './dateExpressions'
import ExpressionButton from './ExpressionButton.vue'

const ExpressionEditor = defineAsyncComponent(() => import('./ExpressionEditor.vue'))
defineProps<{ nodeId: string; runId?: string; label: string; readonly?: boolean; target?: TemporalTarget; startNow?: boolean; previewIssue?: (value: unknown) => string }>()
const selection = ref<{ from: number; to: number }>()
const value = defineModel<string>({ required: true })
</script>

<template>
  <code
    v-if="readonly"
    class="min-w-0 flex-1 overflow-x-auto whitespace-pre text-xs"
  >{{ value }}</code>
  <ExpressionEditor
    v-else
    v-model="value"
    compact
    column
    :target="target"
    :start-now="startNow"
    :label="label"
    @selection="selection = $event"
  >
    <template #actions>
      <ExpressionButton
        :node-id="nodeId"
        :run-id="runId"
        :value="value"
        :selection="selection"
        :target="target"
        :preview-issue="previewIssue"
        column
        template-mode
        @apply="value = $event"
      />
    </template>
  </ExpressionEditor>
</template>
