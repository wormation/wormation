<script setup lang="ts">
import { computed, ref, watch } from 'vue'

import { Input } from '@/components/ui/input'
import type { InternalColumnSpec } from '@/gen/wormation/v1/table_pb'
import TableValueInput from '@/tables/TableValueInput.vue'
import { controlValue, encodeValue, Kind, selectOptions } from '@/tables/values'

const props = defineProps<{ spec: InternalColumnSpec; label: string; value: unknown; required?: boolean; readonly?: boolean; filter?: boolean }>()
const emit = defineEmits<{ change: [value: unknown] }>()
const expression = ref(false)
const raw = ref('')
const error = ref('')
const archived = computed(() => !props.filter && !expression.value && props.spec.kind === Kind.SINGLE_SELECT
  && selectOptions(props.spec).some(({ key, archived }) => key === raw.value && archived))

watch(() => props.value, (value) => {
  if (props.required && value === undefined) return
  expression.value = typeof value === 'string' && value.includes('{{')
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
  raw.value = value
  error.value = ''
  try {
    if (expression.value) {
      if (props.required && !value.includes('{{')) throw new Error('Enter an expression inside {{ and }}.')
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
    <Input
      v-if="expression"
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
      :filter="filter"
      :link-label="required ? label : undefined"
      @update:model-value="change"
    />
    <p
      v-if="error || archived"
      role="alert"
      class="text-xs text-destructive"
    >
      {{ error || 'This option is archived. Choose an active option or restore it.' }}
    </p>
  </div>
</template>
