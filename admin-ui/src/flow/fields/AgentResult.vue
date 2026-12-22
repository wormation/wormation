<script setup lang="ts">
import { computed, inject } from 'vue'
import { Button } from '@/components/ui/button'
import type { Config } from '../schema'
import { mappingContext } from './mapping'
import SubflowInputSchemaField from './SubflowInputSchemaField.vue'

const props = defineProps<{ nodeId: string; agent: boolean; config: Config; readonly?: boolean }>()
const emit = defineEmits<{ change: [patch: Config] }>()
const context = inject(mappingContext, undefined)
const structured = computed(() => !props.agent || !!props.config.outputSchema)
function toggle() {
  if (structured.value) {
    if (window.confirm('Remove the result schema and return text?')) emit('change', { outputSchema: undefined, repairOutput: false })
  } else {
    emit('change', { outputSchema: { type: 'object', properties: {} }, repairOutput: context?.value.newNode === true })
  }
}
</script>
<template>
  <div class="space-y-3">
    <div
      v-if="agent"
      class="flex gap-2"
    >
      <Button
        v-for="mode in ['Text', 'Structured']"
        :key="mode"
        size="sm"
        :variant="structured === (mode === 'Structured') ? 'default' : 'outline'"
        :aria-pressed="structured === (mode === 'Structured')"
        :disabled="readonly || structured === (mode === 'Structured')"
        @click="toggle"
      >
        {{ mode }}
      </Button>
    </div>
    <SubflowInputSchemaField
      v-if="structured"
      :input-id="`${nodeId}-outputSchema`"
      direction="output"
      structured
      :readonly="readonly"
      :model-value="config.outputSchema ?? { type: 'object' }"
      @update:model-value="v => emit('change', { outputSchema: v })"
    />
    <label
      v-if="agent && structured"
      class="flex items-center gap-2 text-sm"
    >
      <input
        type="checkbox"
        :checked="config.repairOutput === true"
        :disabled="readonly"
        @change="emit('change', { repairOutput: config.repairOutput !== true })"
      >
      Repair an invalid final result
    </label>
  </div>
</template>
