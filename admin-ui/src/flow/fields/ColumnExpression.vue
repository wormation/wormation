<script setup lang="ts">
import { defineAsyncComponent } from 'vue'
import ExpressionButton from './ExpressionButton.vue'

const ExpressionEditor = defineAsyncComponent(() => import('./ExpressionEditor.vue'))
defineProps<{ nodeId: string; runId?: string; label: string; readonly?: boolean }>()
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
    class="min-w-0 flex-1"
    :label="label"
  >
    <template #actions>
      <ExpressionButton
        :node-id="nodeId"
        :run-id="runId"
        :value="value"
        template-mode
        @apply="value = $event"
      />
    </template>
  </ExpressionEditor>
</template>
