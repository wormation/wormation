<script setup lang="ts">
import { computed, ref, watch } from 'vue'

import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import ColumnExpression from '@/flow/fields/ColumnExpression.vue'
import { isBareClock, tableTarget } from '@/flow/fields/dateExpressions'
import type { InternalColumnSpec } from '@/gen/wormation/v1/table_pb'
import TableValueInput from '@/tables/TableValueInput.vue'
import { collectionIssue, controlValue, encodeValue, isCollection, Kind, selectOptions } from '@/tables/values'

const props = defineProps<{ spec: InternalColumnSpec; label: string; value: unknown; required?: boolean; readonly?: boolean; filter?: { nodeId: string; runId?: string } }>()
const emit = defineEmits<{ change: [value: unknown] }>()
const expression = ref(false)
const target = computed(() => tableTarget(props.spec.kind))
const startNow = ref(false)
const raw = ref('')
const error = ref('')
const archived = computed(() => !props.filter && !expression.value && props.spec.kind === Kind.SINGLE_SELECT
  && selectOptions(props.spec).some(({ key, archived }) => key === raw.value && archived))

watch(() => props.value, (value) => {
  if (props.required && value === undefined) return
  expression.value = typeof value === 'string' && (value.includes('{{') || isBareClock(value, target.value))
  error.value = !expression.value && !props.filter && isCollection(props.spec.kind) ? collectionIssue(props.spec, value) : ''
  raw.value = expression.value && typeof value === 'string'
    ? value : controlValue(value === undefined ? undefined : JSON.stringify(value), props.spec.kind)
}, { immediate: true })

function setExpression(event: Event) {
  if (!(event.target instanceof HTMLInputElement)) return
  expression.value = event.target.checked
  if (props.required) {
    raw.value = ''
    error.value = ''
    emit('change', undefined)
  }
}

function change(value: string) {
  startNow.value = false
  raw.value = value
  error.value = ''
  try {
    if (expression.value) {
      if (props.required && !value.includes('{{') && !isBareClock(value, target.value)) throw new Error('Enter an expression inside {{ and }}.')
      emit('change', value)
    } else {
      const literal: unknown = JSON.parse(encodeValue(value, props.spec.kind))
      emit('change', literal)
    }
  } catch (failure) {
    error.value = failure instanceof Error ? failure.message : 'Invalid value'
    if (props.required) emit('change', undefined)
  }
}
</script>

<template>
  <div class="space-y-1">
    <label
      v-if="filter"
      class="flex items-center gap-1 text-xs text-muted-foreground"
    >
      <input
        :checked="expression"
        type="checkbox"
        :disabled="readonly"
        :aria-label="`${label} uses an expression`"
        @change="setExpression"
      >
      Expression
    </label>
    <div
      v-if="filter && (target || isCollection(spec.kind)) && expression"
      class="flex min-w-0 flex-wrap items-start gap-1"
    >
      <ColumnExpression
        :node-id="filter.nodeId"
        :run-id="filter.runId"
        :model-value="raw"
        :readonly="readonly"
        :target="target"
        :preview-issue="isCollection(spec.kind) ? value => collectionIssue(spec, value, true) : undefined"
        :label="label"
        :start-now="startNow"
        @update:model-value="change"
      />
    </div>
    <Input
      v-else-if="expression"
      :model-value="raw"
      :aria-label="label"
      :disabled="readonly"
      placeholder="&#123;&#123; $json.field &#125;&#125;"
      @update:model-value="change(String($event))"
    />
    <TableValueInput
      v-else
      :model-value="raw"
      :spec="spec"
      :label="label"
      :disabled="readonly"
      :filter="!!filter"
      :link-label="required ? label : undefined"
      @update:model-value="change"
    />
    <Button
      v-if="filter && target && !readonly && !expression && !raw"
      type="button"
      size="sm"
      variant="outline"
      @click="startNow = true; expression = true"
    >
      Use current time
    </Button>
    <p
      v-if="error || archived"
      role="alert"
      class="text-xs text-destructive"
    >
      {{ error || 'This option is archived. Choose an active option or restore it.' }}
    </p>
  </div>
</template>
