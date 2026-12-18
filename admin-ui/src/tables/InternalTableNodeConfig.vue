<script setup lang="ts">
import { computed, inject, ref, watch } from 'vue'

import { errorMessage, tableClient } from '@/api/client'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import type { Config } from '@/flow/schema'
import { internalBindings, mappingContext } from '@/flow/fields/mapping'
import type { InternalTable, InternalTableSchema } from '@/gen/wormation/v1/table_pb'
import { useAuthStore } from '@/stores/auth'
import TableNodeFilters from '@/tables/TableNodeFilters.vue'
import TableNodeValue from '@/tables/TableNodeValue.vue'
import TableIcon from '@/tables/TableIcon.vue'

const props = defineProps<{ nodeId: string; runId?: string; readonly?: boolean; behaviorVersion?: number }>()
const model = defineModel<Config>({ required: true })
const legacy = computed(() => (props.behaviorVersion ?? 1) === 1)
const paginated = computed(() => legacy.value || model.value.pagination === true)
const auth = useAuthStore()
const tables = ref<InternalTable[]>()
const schema = ref<InternalTableSchema>()
const mapping = inject(mappingContext, undefined)
const bindings = computed(() => {
  const keys = mapping?.value.mappedKeys
  return keys?.size && schema.value ? internalBindings(schema.value.columns, keys, model.value) : undefined
})
const listError = ref('')
const schemaError = ref('')
const operations = [
  { value: 'list', label: 'Select Rows' }, { value: 'get', label: 'Get row' },
  { value: 'create', label: 'Create row' }, { value: 'upsert', label: 'Upsert row' },
  { value: 'update', label: 'Update row' },
  { value: 'delete', label: 'Delete row' },
]
const modes = [{ value: 'omit', label: 'Leave alone' }, { value: 'set', label: 'Set value' }, { value: 'clear', label: 'Clear value' }]
const operation = computed(() => typeof model.value.operation === 'string' ? model.value.operation : 'list')
const tableId = computed(() => typeof model.value.tableId === 'string' ? model.value.tableId : '')
const mapsCells = computed(() => ['create', 'upsert', 'update'].includes(operation.value))
const writes = computed(() => mapsCells.value || operation.value === 'delete')
const keys = computed(() => Array.isArray(model.value.keys) ? model.value.keys.filter((id): id is string => typeof id === 'string') : [])
const cells = computed(() => record(model.value.values) ? model.value.values : {})
const clear = computed(() => Array.isArray(model.value.clear) ? model.value.clear.filter((id): id is string => typeof id === 'string') : [])
const tableOptions = computed(() => {
  if (!tables.value) return []
  const options = tables.value.map((row) => ({ value: row.id, label: row.name }))
  if (tableId.value && !options.some(({ value }) => value === tableId.value)) options.push({ value: tableId.value, label: 'Unavailable table' })
  return options
})
const tableIcons = computed(() => new Map(tables.value?.map(({ id, icon }) => [id, icon])))
const missing = computed(() => {
  if (!schema.value) return []
  const known = new Set(schema.value.columns.map((column) => column.id))
  const mapped = [...Object.keys(cells.value), ...clear.value, ...keys.value]
  return [...new Set(mapped.filter((column) => !known.has(column)))]
})

function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
}

function set(patch: Config) {
  model.value = { ...model.value, ...patch }
}

function setTable(value?: string) {
  set({ tableId: value, filters: undefined, values: undefined, clear: undefined, keys: undefined, cursor: undefined })
}

function setOperation(value?: string) {
  if (value === operation.value) return
  const preserve = mapsCells.value && ['create', 'upsert', 'update'].includes(value ?? '')
  set({ operation: value ?? 'list', filters: undefined, keys: undefined, cursor: undefined,
    ...(preserve ? {} : { values: undefined, clear: undefined }) })
}

function toggleKey(id: string) {
  set({ keys: keys.value.includes(id) ? keys.value.filter(key => key !== id) : [...keys.value, id] })
}

function setCell(id: string, mode: string | undefined, value?: unknown) {
  const next = { ...cells.value }
  const cleared = clear.value.filter((column) => column !== id)
  if (mode === 'set') next[id] = value ?? null
  else delete next[id]
  if (mode === 'clear') cleared.push(id)
  set({ values: next, clear: cleared })
}

function scalar(value: unknown): string {
  return typeof value === 'string' || typeof value === 'number' ? String(value) : ''
}

function integerField(key: string, value: string | number) {
  const raw = String(value).trim()
  set({ [key]: raw === '' ? undefined : /^\d+$/.test(raw) ? Number(raw) : raw })
}

watch(() => auth.user?.tenantId, async (_, __, onCleanup) => {
  const abort = new AbortController()
  onCleanup(() => abort.abort())
  tables.value = undefined
  listError.value = ''
  try {
    const response = await tableClient.listTables({}, { signal: abort.signal })
    if (!abort.signal.aborted) tables.value = response.tables
  } catch (failure) {
    if (!abort.signal.aborted) listError.value = errorMessage(failure)
  }
}, { immediate: true })

watch([tableId, () => auth.user?.tenantId], async ([id], _, onCleanup) => {
  const abort = new AbortController()
  onCleanup(() => abort.abort())
  schema.value = undefined
  schemaError.value = ''
  if (!id) return
  try {
    const response = await tableClient.getTable({ tableId: id }, { signal: abort.signal })
    if (!abort.signal.aborted) schema.value = response.schema
  } catch (failure) {
    if (!abort.signal.aborted) schemaError.value = errorMessage(failure)
  }
}, { immediate: true })
</script>

<template>
  <div class="space-y-3">
    <SimpleSelect
      :model-value="operation"
      :options="operations"
      :disabled="readonly"
      aria-label="Internal table operation"
      @update:model-value="setOperation"
    />
    <SimpleSelect
      :key="tables ? 'tables' : 'loading'"
      :model-value="tables ? tableId || undefined : undefined"
      :options="tableOptions"
      :placeholder="tables || listError ? 'Select table' : 'Loading tables…'"
      :disabled="!tables || readonly"
      aria-label="Internal table"
      @update:model-value="setTable"
    >
      <template #selected="{ option }">
        <span class="flex min-w-0 items-center gap-2">
          <TableIcon
            :icon="tableIcons.get(option.value)"
            class="size-4 shrink-0"
          />
          <span class="truncate">{{ option.label }}</span>
        </span>
      </template>
      <template #option="{ option }">
        <span class="flex items-center gap-2">
          <TableIcon
            :icon="tableIcons.get(option.value)"
            class="size-4 shrink-0"
          />
          {{ option.label }}
        </span>
      </template>
    </SimpleSelect>
    <p
      v-if="listError || schemaError"
      role="alert"
      class="text-sm text-destructive"
    >
      {{ listError || schemaError }}
    </p>
    <p
      v-if="writes"
      class="rounded-md border p-2 text-sm"
    >
      Testing this node changes real rows in the selected table.
    </p>
    <div
      v-if="missing.length"
      role="alert"
      class="space-y-1 text-sm text-destructive"
    >
      <p>Some mapped columns no longer exist. Remove those mappings and select the intended columns.</p>
      <Button
        size="sm"
        variant="outline"
        :disabled="readonly"
        @click="set({ values: Object.fromEntries(Object.entries(cells).filter(([id]) => !missing.includes(id))), clear: clear.filter((id) => !missing.includes(id)), keys: keys.some(id => missing.includes(id)) ? [] : model.keys })"
      >
        Remove unresolved mappings
      </Button>
    </div>
    <template v-if="operation === 'list'">
      <label
        :for="`${nodeId}-limit`"
        class="text-sm font-medium"
      >Limit</label>
      <Input
        :id="`${nodeId}-limit`"
        :model-value="scalar(model.limit)"
        :disabled="readonly"
        placeholder="50 or expression"
        @update:model-value="integerField('limit', $event)"
      />
      <label class="flex items-center gap-2 text-sm">
        <Switch
          :model-value="paginated"
          :disabled="readonly || legacy"
          aria-label="Paginate results"
          @update:model-value="set({ pagination: $event, cursor: $event ? model.cursor : undefined })"
        />
        Paginate results
      </label>
      <p
        v-if="!paginated"
        class="text-xs text-muted-foreground"
      >
        Returns only the first batch. More rows may match.
      </p>
      <Input
        v-else
        :disabled="readonly"
        :model-value="scalar(model.cursor)"
        aria-label="Page cursor or expression"
        placeholder="Optional cursor or expression"
        @update:model-value="set({ cursor: $event || undefined })"
      />
      <TableNodeFilters
        v-if="schema"
        :key="tableId"
        :model-value="model.filters"
        :columns="schema.columns"
        :readonly="readonly"
        @update:model-value="set({ filters: $event })"
      />
    </template>
    <template v-if="['get', 'update', 'delete'].includes(operation)">
      <Input
        :model-value="scalar(model.rowId)"
        aria-label="Row ID or expression"
        placeholder="Row UUID or expression"
        @update:model-value="set({ rowId: $event || undefined })"
      />
      <Input
        v-if="operation !== 'get'"
        :model-value="scalar(model.revision)"
        aria-label="Expected revision or expression"
        placeholder="Optional revision or expression"
        @update:model-value="integerField('revision', $event)"
      />
    </template>
    <template v-if="schema && mapsCells">
      <p
        v-if="operation === 'upsert'"
        class="text-sm text-muted-foreground"
      >
        Set values and select one or more conflict keys. All keys must match the same row.
        No match inserts a row. Multiple matches or a null key fail the batch.
      </p>
      <div
        v-if="bindings"
        class="space-y-1"
      >
        <Button
          v-if="Object.keys(bindings).length"
          size="sm"
          variant="outline"
          :disabled="readonly"
          @click="set(bindings)"
        >
          Use mapped fields
        </Button>
        <p class="text-xs text-muted-foreground">
          {{ Object.keys(bindings).length ? 'Fill matching fields from Map Fields. Existing values and clears are preserved.' : 'No unassigned fields match the output keys of Map Fields.' }}
        </p>
      </div>
      <div
        v-for="column in schema.columns"
        :key="column.id"
        class="space-y-1 rounded-md border p-2"
      >
        <template v-if="column.spec">
          <div class="flex flex-wrap items-baseline gap-2">
            <span class="text-sm font-medium">{{ column.spec.name }}</span>
            <code class="text-xs text-muted-foreground">{{ column.key }}</code>
          </div>
          <SimpleSelect
            :model-value="clear.includes(column.id) ? 'clear' : Object.hasOwn(cells, column.id) ? 'set' : 'omit'"
            :options="modes"
            :disabled="readonly || keys.includes(column.id)"
            :aria-label="`Mapping for ${column.spec.name}`"
            @update:model-value="setCell(column.id, $event)"
          />
          <label
            v-if="operation === 'upsert'"
            class="flex items-center gap-1 text-xs"
          >
            <input
              type="checkbox"
              :aria-label="`Conflict key for ${column.spec.name}`"
              :checked="keys.includes(column.id)"
              :disabled="readonly || (!keys.includes(column.id) && !Object.hasOwn(cells, column.id))"
              @change="toggleKey(column.id)"
            >
            Conflict key
          </label>
          <TableNodeValue
            v-if="Object.hasOwn(cells, column.id)"
            :spec="column.spec"
            :label="column.spec.name"
            :value="cells[column.id]"
            :readonly="readonly"
            @change="setCell(column.id, 'set', $event)"
          />
        </template>
      </div>
    </template>
  </div>
</template>
