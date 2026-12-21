<script setup lang="ts">
import { Braces } from '@lucide/vue'
import { defineAsyncComponent, ref } from 'vue'

import { Button } from '@/components/ui/button'
import type { TemporalTarget } from './dateExpressions'

const ExpressionDialog = defineAsyncComponent(() => import('./ExpressionDialog.vue'))
defineProps<{ value?: string; nodeId: string; runId?: string; disabled?: boolean; templateMode?: boolean; selection?: { from: number; to: number }; target?: TemporalTarget; column?: boolean; previewIssue?: (value: unknown) => string }>()
const emit = defineEmits<{ apply: [value: string] }>()
const open = ref(false)
const asking = ref(false)

function show(ask = false) {
  asking.value = ask
  open.value = true
}
defineExpose({ show })
</script>

<template>
  <Button
    :title="templateMode ? 'Expand expression and preview' : 'Edit expression'"
    :aria-label="templateMode ? 'Expand expression and preview' : 'Edit expression'"
    variant="ghost"
    size="icon-sm"
    :disabled="disabled"
    @click="show()"
  >
    <Braces />
  </Button>
  <ExpressionDialog
    v-if="open"
    :value="value"
    :run-id="runId"
    :node-id="nodeId"
    :asking="asking"
    :selection="selection"
    :template-mode="templateMode"
    :target="target"
    :column="column"
    :preview-issue="previewIssue"
    @apply="emit('apply', $event); open = false"
    @close="open = false"
  />
</template>
