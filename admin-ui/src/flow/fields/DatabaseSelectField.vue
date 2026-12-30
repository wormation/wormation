<script setup lang="ts">
import { ArrowDown, ArrowUp, Plus, X } from '@lucide/vue'
import { computed } from 'vue'

import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import { type Config, parameterExpression } from '../schema'
import DatabaseCatalogPicker from './DatabaseCatalogPicker.vue'
import DatabaseFiltersField from './DatabaseFiltersField.vue'
import ExpressionModeField from './ExpressionModeField.vue'

const props = defineProps<{
  config: Config
  credential?: string
  namespace?: string
  relation?: string
  nodeId: string
  runId?: string
  readonly?: boolean
}>()
const emit = defineEmits<{ change: [Partial<Config>]; binding: [name: string, value?: string] }>()
const directions = [{ value: 'asc', label: 'Ascending' }, { value: 'desc', label: 'Descending' }]
type Sort = { column: string; direction: string }

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function isSort(value: unknown): value is Sort {
  return isRecord(value) && typeof value.column === 'string' && typeof value.direction === 'string'
}

const columns = computed(() => Array.isArray(props.config.columns)
  ? props.config.columns.filter((value): value is string => typeof value === 'string') : [])
const sort = computed(() => Array.isArray(props.config.sort) ? props.config.sort.filter(isSort) : [])
const browse = computed(() => props.namespace && props.relation ? props.credential : undefined)
const offset = computed(() => typeof props.config.offset === 'string' || typeof props.config.offset === 'number'
  ? String(props.config.offset) : '')

function changeRow<T>(field: string, rows: T[], index: number, row: T) {
  emit('change', { [field]: rows.map((previous, i) => i === index ? row : previous) })
}

function removeRow<T>(field: string, rows: T[], index: number) {
  emit('change', { [field]: rows.filter((_, i) => i !== index) })
}

function moveSort(index: number, direction: number) {
  const rows = [...sort.value]
  const row = rows[index]
  const target = rows[index + direction]
  if (!row || !target) return
  rows[index] = target
  rows[index + direction] = row
  emit('change', { sort: rows })
}

</script>

<template>
  <div class="grid gap-3">
    <p
      v-if="config.operation === 'exists'"
      class="text-sm"
    >
      {{ config.existsOutput !== 'filter' ? 'Route each original item to true or false.'
        : config.passWhen === 'notExists' ? 'Pass each original item on main if no row matches. Drop the others.'
          : 'Pass each original item on main if a row matches. Drop the others.' }}
      Without conditions, check whether the table has any rows.
    </p>
    <p
      v-else-if="config.operation === 'count'"
      class="text-sm"
    >
      Count all matches per item. No conditions counts the entire table.
    </p>
    <p
      v-else-if="config.operation === 'update' || config.operation === 'delete'"
      role="alert"
      class="text-sm text-destructive"
    >
      {{ config.operation === 'delete' ? 'Delete' : 'Update' }} all matching rows for each input item. At least one condition is required.
    </p>
    <fieldset
      v-else
      class="grid gap-1"
    >
      <legend class="mb-1 text-sm font-medium">
        Columns
      </legend>
      <ExpressionModeField
        :node-id="nodeId"
        :run-id="runId"
        :input-id="`${nodeId}-database-columns`"
        label="Columns"
        runtime-type="array"
        :model-value="columns"
        :binding="parameterExpression(config, 'columns')"
        :readonly="readonly"
        @update:binding="emit('binding', 'columns', $event)"
      >
        <div class="grid gap-1">
          <p
            v-if="!columns.length"
            class="text-xs text-muted-foreground"
          >
            All columns
          </p>
          <div
            v-for="(column, i) in columns"
            :key="i"
            class="flex items-start gap-1"
          >
            <DatabaseCatalogPicker
              class="flex-1"
              label="Column"
              :model-value="column"
              :credential="browse"
              :namespace="namespace"
              :relation="relation"
              :readonly="readonly"
              @update:model-value="changeRow('columns', columns, i, $event ?? '')"
            />
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label="Remove column"
              @click="removeRow('columns', columns, i)"
            >
              <X />
            </Button>
          </div>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            class="justify-self-start"
            @click="emit('change', { columns: [...columns, ''] })"
          >
            <Plus /> Add column
          </Button>
        </div>
      </ExpressionModeField>
    </fieldset>

    <DatabaseFiltersField
      :config="config"
      :node-id="nodeId"
      :run-id="runId"
      :readonly="readonly"
      :credential="browse"
      :namespace="namespace"
      :relation="relation"
      @change="emit('change', $event)"
      @binding="(field, value) => emit('binding', field, value)"
    />

    <template v-if="config.operation === 'select'">
      <fieldset class="grid gap-2">
        <legend class="mb-1 text-sm font-medium">
          Sort order
        </legend>
        <ExpressionModeField
          :node-id="nodeId"
          :run-id="runId"
          :input-id="`${nodeId}-database-sort`"
          label="Sort order"
          runtime-type="array"
          :model-value="sort"
          :binding="parameterExpression(config, 'sort')"
          :readonly="readonly"
          @update:binding="emit('binding', 'sort', $event)"
        >
          <div class="grid gap-2">
            <div
              v-for="(entry, i) in sort"
              :key="i"
              class="grid gap-1 rounded-md border p-2"
            >
              <DatabaseCatalogPicker
                label="Sort column"
                :model-value="entry.column"
                :credential="browse"
                :namespace="namespace"
                :relation="relation"
                :readonly="readonly"
                @update:model-value="changeRow('sort', sort, i, { ...entry, column: $event ?? '' })"
              />
              <div class="flex items-center gap-1">
                <SimpleSelect
                  aria-label="Sort direction"
                  :model-value="entry.direction"
                  :options="directions"
                  @update:model-value="changeRow('sort', sort, i, { ...entry, direction: $event ?? 'asc' })"
                />
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  aria-label="Move sort column up"
                  :disabled="i === 0"
                  @click="moveSort(i, -1)"
                >
                  <ArrowUp />
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  aria-label="Move sort column down"
                  :disabled="i === sort.length - 1"
                  @click="moveSort(i, 1)"
                >
                  <ArrowDown />
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  aria-label="Remove sort column"
                  @click="removeRow('sort', sort, i)"
                >
                  <X />
                </Button>
              </div>
            </div>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              class="justify-self-start"
              @click="emit('change', { sort: [...sort, { column: '', direction: 'asc' }] })"
            >
              <Plus /> Add sort column
            </Button>
          </div>
        </ExpressionModeField>
      </fieldset>

      <div class="grid gap-1">
        <label
          :for="`${nodeId}-database-limit`"
          class="text-sm font-medium"
        >Row limit</label>
        <ExpressionModeField
          :node-id="nodeId"
          :run-id="runId"
          :input-id="`${nodeId}-database-limit`"
          label="Row limit"
          runtime-type="number"
          :model-value="typeof config.limit === 'number' ? config.limit : 100"
          :binding="parameterExpression(config, 'limit')"
          :readonly="readonly"
          @update:binding="emit('binding', 'limit', $event)"
        >
          <Input
            :id="`${nodeId}-database-limit`"
            type="number"
            min="1"
            max="1000"
            :model-value="typeof config.limit === 'number' ? config.limit : 100"
            class="h-8"
            @update:model-value="emit('change', { limit: $event === '' ? undefined : Number($event) })"
          />
        </ExpressionModeField>
      </div>
      <label class="flex items-center gap-2 text-sm">
        <Switch
          :model-value="config.pagination === true"
          @update:model-value="emit('change', { pagination: $event })"
        />
        Paginate results
      </label>
      <template v-if="config.pagination === true">
        <div class="grid gap-1">
          <label
            :for="`${nodeId}-database-offset`"
            class="text-sm font-medium"
          >Offset</label>
          <ExpressionModeField
            v-if="!readonly"
            :node-id="nodeId"
            :run-id="runId"
            :input-id="`${nodeId}-database-offset`"
            :model-value="offset"
            label="Offset"
            @update:model-value="emit('change', { offset: $event })"
          >
            <template #default="{ value, update }">
              <Input
                :id="`${nodeId}-database-offset`"
                :model-value="typeof value === 'string' ? value : ''"
                placeholder="0"
                class="h-8"
                @update:model-value="update"
              />
            </template>
          </ExpressionModeField>
          <template v-else>
            <Input
              :id="`${nodeId}-database-offset`"
              :model-value="offset"
              class="h-8"
              readonly
            />
          </template>
        </div>
        <p class="text-xs text-muted-foreground">
          The primary key is added to the sort for stable pages. For a table or view without a primary key, use a unique sort.
        </p>
        <ExpressionModeField
          v-if="sort.length || parameterExpression(config, 'sort') !== undefined"
          :node-id="nodeId"
          :run-id="runId"
          :input-id="`${nodeId}-database-unique-sort`"
          label="Unique sort"
          runtime-type="boolean"
          :model-value="config.uniqueSort === true"
          :binding="parameterExpression(config, 'uniqueSort')"
          :readonly="readonly"
          @update:binding="emit('binding', 'uniqueSort', $event)"
        >
          <label class="flex items-center gap-2 text-sm">
            <Switch
              :id="`${nodeId}-database-unique-sort`"
              :model-value="config.uniqueSort === true"
              @update:model-value="emit('change', { uniqueSort: $event })"
            />
            The sort columns uniquely identify each row
          </label>
        </ExpressionModeField>
      </template>
    </template>
  </div>
</template>
