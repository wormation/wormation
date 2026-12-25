<script setup lang="ts">
import { computed } from 'vue'

import type { InternalColumnSpec } from '@/gen/wormation/v1/table_pb'
import TableNodeValue from '@/tables/TableNodeValue.vue'
import { collectionIssue, filterTakesValue, isCollection, Kind, Op } from '@/tables/values'

type Operands = { value?: unknown; upper?: unknown }
const props = defineProps<{
  context: { nodeId: string; runId?: string }
  field?: string
  spec?: InternalColumnSpec
  operator?: Op
  operatorValid: boolean
  label: string
  operand: Operands
  readonly?: boolean
}>()
const emit = defineEmits<{ change: [Operands] }>()
const takesValue = computed(() => props.operator !== undefined && filterTakesValue(props.operator))
const problem = computed(() => {
  if (!props.field) return 'Choose a column.'
  if (!props.spec) return 'This column no longer exists. Choose another column or remove the condition.'
  if (!props.operatorValid) return props.operator === undefined ? 'Choose an operator.' : 'Choose an operator for this column type.'
  if (!takesValue.value) return ''
  const { value, upper } = props.operand
  if (value === undefined || (value === null && props.spec.kind !== Kind.JSON)) return 'Enter a value.'
  if (isCollection(props.spec.kind) && !(typeof value === 'string' && value.includes('{{'))) return collectionIssue(props.spec, value, true)
  if (value === '' && props.operator !== undefined && [Op.STARTS_WITH, Op.ENDS_WITH, Op.NOT_STARTS_WITH, Op.NOT_ENDS_WITH].includes(props.operator)) return 'Enter a nonempty prefix or suffix.'
  if (props.operator === Op.RANGE && (upper === undefined || upper === null)) return 'Enter the upper bound.'
  return ''
})
</script>

<template>
  <template v-if="spec && operatorValid && takesValue">
    <TableNodeValue
      :spec="spec"
      :label="`${label} value`"
      :value="operand.value"
      :readonly="readonly"
      required
      :filter="context"
      @change="emit('change', { ...operand, value: $event })"
    />
    <TableNodeValue
      v-if="operator === Op.RANGE"
      :spec="spec"
      :label="`${label} upper bound`"
      :value="operand.upper"
      :readonly="readonly"
      required
      :filter="context"
      @change="emit('change', { ...operand, upper: $event })"
    />
  </template>
  <p
    v-if="problem"
    class="text-xs text-destructive"
  >
    {{ problem }}
  </p>
</template>
