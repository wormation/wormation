<script setup lang="ts">
import { computed, shallowRef, toRaw, watch } from 'vue'

import FilterBuilder from '@/components/FilterBuilder.vue'
import type { FilterCondition, FilterGroup } from '@/components/filterBuilder'
import type { InternalColumn } from '@/gen/wormation/v1/table_pb'
import TableFilterOperands from '@/tables/TableFilterOperands.vue'
import { Op, tableFilterOptions } from '@/tables/values'

const props = defineProps<{ nodeId: string; runId?: string; columns: InternalColumn[]; readonly?: boolean }>()
const model = defineModel<unknown>()
const limits = { conditions: 64, groups: 16, depth: 4 }
const operators = new Map<number, string>([
  [Op.EMPTY, 'empty'], [Op.NOT_EMPTY, 'not_empty'], [Op.IS_TRUE, 'is_true'],
  [Op.IS_FALSE, 'is_false'], [Op.EQUAL, 'equal'], [Op.CONTAINS, 'contains'],
  [Op.LESS, 'less'], [Op.GREATER, 'greater'], [Op.RANGE, 'range'],
  [Op.STARTS_WITH, 'starts_with'], [Op.ENDS_WITH, 'ends_with'],
  [Op.CONTAINS_ANY, 'contains_any'], [Op.CONTAINS_ALL, 'contains_all'], [Op.CONTAINS_NONE, 'contains_none'],
  [Op.NOT_EQUAL, 'not_equal'], [Op.NOT_CONTAINS, 'not_contains'],
  [Op.NOT_STARTS_WITH, 'not_starts_with'], [Op.NOT_ENDS_WITH, 'not_ends_with'],
])
const operatorNumbers = new Map([...operators].map(([number, operator]) => [operator, number]))
const specs = computed(() => new Map(props.columns.map(({ id, spec }) => [id, spec])))
const fields = computed(() => props.columns.flatMap(({ id, spec }) => spec ? [{ value: id, label: spec.name }] : []))
const tree = shallowRef<FilterGroup>()
let lastEmitted: unknown
let loaded = 0

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function listOperators(field: string) {
  const kind = specs.value.get(field)?.kind
  if (kind === undefined) return []
  return tableFilterOptions(kind).flatMap(({ value, label }) => {
    const operator = operators.get(Number(value))
    return operator ? [{ value: operator, label }] : []
  })
}

function readGroup(value: unknown, id: string, depth: number, legacy = false): FilterGroup | undefined {
  if (!record(value) || depth > limits.depth
    || (value.combinator !== 'and' && value.combinator !== 'or') || !Array.isArray(value.children)) return
  const children: FilterGroup['children'] = []
  for (const [index, child] of value.children.entries()) {
    if (!record(child)) return
    const childId = `${id}-${index}`
    if ('combinator' in child || 'children' in child) {
      if (legacy) return
      const group = readGroup(child, childId, depth + 1)
      if (!group) return
      children.push(group)
    } else {
      if ((child.column !== undefined && typeof child.column !== 'string')
        || (child.operator !== undefined && typeof child.operator !== 'string')) return
      children.push({
        kind: 'condition', id: childId, field: child.column, operator: child.operator,
        operands: { value: legacy && !Object.hasOwn(child, 'value') ? null : child.value, upper: child.upper },
      })
    }
  }
  return { kind: 'group', id, combinator: value.combinator, children }
}

function operandsOf(condition: FilterCondition) {
  const operands = record(condition.operands) ? condition.operands : {}
  return { value: operands.value, upper: operands.upper }
}

function filterValue(condition: FilterCondition) {
  return { column: condition.field, operator: condition.operator, ...operandsOf(condition) }
}

type StoredGroup = { combinator: FilterGroup['combinator']; children: (StoredGroup | ReturnType<typeof filterValue>)[] }

function writeGroup(group: FilterGroup): StoredGroup {
  return {
    combinator: group.combinator,
    children: group.children.map((entry) => entry.kind === 'group' ? writeGroup(entry) : filterValue(entry)),
  }
}

watch(model, (value) => {
  if (tree.value && toRaw(value) === lastEmitted) return
  const legacy = Array.isArray(value) || value === undefined
  tree.value = readGroup(legacy ? { combinator: 'and', children: value ?? [] } : value, `loaded-${++loaded}`, 1, legacy)
}, { immediate: true })

function set(group: FilterGroup) {
  tree.value = group
  lastEmitted = group.children.length ? writeGroup(group) : undefined
  model.value = lastEmitted
}
</script>

<template>
  <FilterBuilder
    v-if="tree"
    :key="tree.id"
    :model-value="tree"
    title="Row filters"
    empty-text="Without conditions, all rows match."
    :fields="fields"
    :operators="listOperators"
    :limits="limits"
    :readonly="readonly"
    @update:model-value="set"
  >
    <template #operands="{ condition, label, update }">
      <TableFilterOperands
        :key="`${condition.field}-${condition.operator}`"
        :context="{ nodeId, runId }"
        :field="condition.field"
        :spec="condition.field ? specs.get(condition.field) : undefined"
        :operator="condition.operator ? operatorNumbers.get(condition.operator) : undefined"
        :operator-valid="!!condition.field && listOperators(condition.field).some(({ value }) => value === condition.operator)"
        :label="label"
        :operand="operandsOf(condition)"
        :readonly="readonly"
        @change="update"
      />
    </template>
  </FilterBuilder>
  <p
    v-else
    role="alert"
    class="text-sm text-destructive"
  >
    These filters could not be opened. Open the node’s JSON to repair the filter structure.
  </p>
</template>
