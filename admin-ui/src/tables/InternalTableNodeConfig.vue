<script setup lang="ts">
import { computed, inject, ref, watch } from 'vue'
import { Plus, X } from '@lucide/vue'

import { errorMessage, tableClient } from '@/api/client'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import type { Config } from '@/flow/schema'
import { allowMapping, DATA_FIELD } from '@/flow/dataMapping'
import ColumnExpression from '@/flow/fields/ColumnExpression.vue'
import { collectionIssue, columnKindLabel, isCollection } from '@/tables/values'
import { isBareClock, nowTemplate, tableTarget } from '@/flow/fields/dateExpressions'
import { internalBindings, mappingContext } from '@/flow/fields/mapping'
import type { InternalTableSchema } from '@/gen/wormation/v1/table_pb'
import { useAuthStore } from '@/stores/auth'
import TableNodeFilters from '@/tables/TableNodeFilters.vue'
import TableNodeValue from '@/tables/TableNodeValue.vue'
import TablePicker from './TablePicker.vue'
import { tableChoices, type TableChoice } from './tableChoices'

const props = defineProps<{ nodeId: string; runId?: string; readonly?: boolean; behaviorVersion?: number }>()
const model = defineModel<Config>({ required: true })
const legacy = computed(() => (props.behaviorVersion ?? 1) === 1)
const paginated = computed(() => legacy.value || model.value.pagination === true)
const auth = useAuthStore()
const tables = ref<TableChoice[]>()
const schema = ref<InternalTableSchema>()
const mapping = inject(mappingContext, undefined)
const bindings = computed(() => {
  const keys = mapping?.value.mappedKeys
  return keys?.size && schema.value ? internalBindings(schema.value.columns, keys, model.value) : undefined
})
const listError = ref('')
const schemaError = ref('')
const operations = computed(() => [
  { value: 'list', label: 'Select Rows' },
  ...((props.behaviorVersion ?? 1) >= 3 ? [{ value: 'exists', label: 'Row Exists' }] : []),
  { value: 'get', label: 'Get row' },
  { value: 'create', label: 'Insert row' }, { value: 'upsert', label: 'Upsert row' },
  { value: 'update', label: 'Update row' },
  { value: 'delete', label: 'Delete row' },
])
const operation = computed(() => typeof model.value.operation === 'string' ? model.value.operation : 'list')
const existsOutputs = [{ value: 'branches', label: 'True and false' }, { value: 'filter', label: 'Filter' }]
const passChoices = [{ value: 'exists', label: 'A row exists' }, { value: 'notExists', label: 'No row exists' }]
const filtering = computed(() => model.value.existsOutput === 'filter')
const passWhen = computed(() => model.value.passWhen === 'notExists' ? 'notExists' : 'exists')
const tableId = computed(() => typeof model.value.tableId === 'string' ? model.value.tableId : '')
const mapsCells = computed(() => ['create', 'upsert', 'update'].includes(operation.value))
const writes = computed(() => mapsCells.value || operation.value === 'delete')
const keys = computed(() => Array.isArray(model.value.keys) ? model.value.keys.filter((id): id is string => typeof id === 'string') : [])
const cells = computed(() => record(model.value.values) ? model.value.values : {})
const clear = computed(() => Array.isArray(model.value.clear) ? model.value.clear.filter((id): id is string => typeof id === 'string') : [])
const adding = ref(false)
watch([tableId, operation, schema], () => { adding.value = false })
const assigned = computed(() => new Set([...Object.keys(cells.value), ...clear.value]))
const columns = computed(() => schema.value?.columns.filter(column => column.spec) ?? [])
const available = computed(() => columns.value.filter(column => !assigned.value.has(column.id)))
// Internal tables persist templates as strings. Keep the editor open while
// the user replaces the entire expression, including its opening braces.
const drafts = ref(new Map<string, string>())
const startNow = ref<string>()
watch([tableId, operation, () => props.readonly], () => { startNow.value = undefined })
watch(assigned, ids => {
  for (const [id, draft] of drafts.value) {
    if (!ids.has(id) || cells.value[id] !== draft) drafts.value.delete(id)
  }
})
const mapped = computed(() => columns.value.filter(column => assigned.value.has(column.id)).map(column => {
  const value = cells.value[column.id]
  const target = column.spec && tableTarget(column.spec.kind)
  const expression = typeof value === 'string' && (value.includes('{{') || drafts.value.has(column.id) || isBareClock(value, target))
    ? value : undefined
  const spec = column.spec
  const previewIssue = spec && isCollection(spec.kind) ? (value: unknown) => collectionIssue(spec, value) : undefined
  return { column, expression, target, previewIssue }
}))

function editExpression(id: string, value: string) {
  if (startNow.value === id) startNow.value = undefined
  drafts.value.set(id, value)
  setCell(id, 'set', value)
}

function useCurrentTime(id: string) {
  if (props.readonly || cells.value[id] !== null) return
  editExpression(id, '{{  }}')
  // Let the mounted editor insert the clock in one undoable transaction.
  startNow.value = id
}

function choose(id: string, event: Event) {
  if (props.readonly || !(event.target instanceof HTMLSelectElement)) return
  const mode = event.target.value
  if (mode === 'expression') editExpression(id, '{{  }}')
  else setCell(id, mode)
}

function addColumn(event: Event) {
  if (props.readonly || !(event.target instanceof HTMLSelectElement)) return
  const id = event.target.value
  if (!available.value.some(column => column.id === id)) return
  setCell(id, 'set')
  adding.value = false
}

function drop(id: string, event: DragEvent) {
  const expression = event.dataTransfer?.getData(DATA_FIELD)
  if (!expression || props.readonly) return
  event.preventDefault()
  event.stopPropagation()
  setCell(id, 'set', expression)
}
const tableOptions = computed(() => {
  if (!tables.value) return []
  const options = [...tables.value]
  if (tableId.value && !options.some(({ value }) => value === tableId.value)) options.push({ value: tableId.value, label: 'Unavailable table' })
  return options
})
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
  if (!value || value === tableId.value || props.readonly) return
  set({ tableId: value, filters: undefined, values: undefined, clear: undefined, keys: undefined, cursor: undefined })
}

function setOperation(value?: string) {
  if (value === operation.value) return
  const preserve = mapsCells.value && ['create', 'upsert', 'update'].includes(value ?? '')
  const reads = ['list', 'exists']
  const filters = reads.includes(operation.value) && reads.includes(value ?? 'list') ? model.value.filters : undefined
  set({ operation: value ?? 'list', filters, keys: undefined, cursor: undefined,
    ...(preserve ? {} : { values: undefined, clear: undefined }) })
}

function toggleKey(id: string) {
  set({ keys: keys.value.includes(id) ? keys.value.filter(key => key !== id) : [...keys.value, id] })
}

function setCell(id: string, mode: string | undefined, value?: unknown) {
  const next = { ...cells.value }
  const cleared = clear.value.filter((column) => column !== id)
  if (mode === 'set') next[id] = value ?? (isCollection(columns.value.find(column => column.id === id)?.spec?.kind) ? [] : null)
  else delete next[id]
  if (mode === 'clear') cleared.push(id)
  set({
    values: next,
    clear: cleared,
    ...(mode !== 'set' && keys.value.includes(id) ? { keys: keys.value.filter(key => key !== id) } : {}),
  })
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
    const response = await tableClient.listTables({ includeFolders: true }, { signal: abort.signal })
    if (!abort.signal.aborted) tables.value = tableChoices(response)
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
    <template v-if="operation === 'exists' && (behaviorVersion ?? 1) >= 4">
      <label
        :for="`${nodeId}-exists-output`"
        class="text-sm font-medium"
      >Output</label>
      <SimpleSelect
        :id="`${nodeId}-exists-output`"
        :model-value="filtering ? 'filter' : 'branches'"
        :options="existsOutputs"
        :disabled="readonly"
        @update:model-value="set({ existsOutput: $event })"
      />
      <template v-if="filtering">
        <label
          :for="`${nodeId}-pass-when`"
          class="text-sm font-medium"
        >Pass items when</label>
        <SimpleSelect
          :id="`${nodeId}-pass-when`"
          :model-value="passWhen"
          :options="passChoices"
          :disabled="readonly"
          @update:model-value="set({ passWhen: $event })"
        />
      </template>
    </template>
    <TablePicker
      :key="tables ? 'tables' : 'loading'"
      :model-value="tables ? tableId || undefined : undefined"
      :options="tableOptions"
      :placeholder="tables || listError ? 'Select table' : 'Loading tables…'"
      :disabled="!tables || readonly"
      label="Internal table"
      @update:model-value="setTable"
    />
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
    </template>
    <template v-if="operation === 'list' || operation === 'exists'">
      <p
        v-if="operation === 'exists'"
        class="text-sm text-muted-foreground"
      >
        {{ !filtering ? 'Each input goes unchanged to true if a row matches, or false otherwise.'
          : passWhen === 'notExists' ? 'Each input continues unchanged on main if no row matches. Others are dropped.'
            : 'Each input continues unchanged on main if a row matches. Others are dropped.' }}
        Without filters, this checks whether the table has any rows. Use Select Rows to retrieve records.
      </p>
      <TableNodeFilters
        v-if="schema"
        :key="tableId"
        :node-id="nodeId"
        :run-id="runId"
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
      <div class="text-sm font-medium">
        Column values
      </div>
      <p
        v-if="!readonly"
        class="text-xs text-muted-foreground"
      >
        Add only the columns you want to write. Type a value or drop an input field.
      </p>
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
        v-for="{ column, expression, target, previewIssue } in mapped"
        :key="column.id"
        class="grid min-w-0 gap-1 border-b py-2"
        @dragover="allowMapping($event, !readonly)"
        @drop="drop(column.id, $event)"
      >
        <template v-if="column.spec">
          <div
            class="flex min-w-0 items-center gap-x-2 text-xs"
            :class="expression !== undefined ? 'rounded-md bg-muted/80 px-1.5 py-0.5' : 'flex-wrap'"
          >
            <span
              class="min-w-0 flex-1 truncate text-sm font-semibold"
              :title="`${column.spec.name} (${column.key})`"
            >{{ column.spec.name }}</span>
            <code class="max-w-[30%] truncate text-muted-foreground">{{ column.key }}</code>
            <span class="truncate text-muted-foreground">{{ columnKindLabel(column.spec) }}</span>
            <label
              v-if="operation === 'upsert'"
              class="flex shrink-0 items-center gap-1"
            >
              <input
                type="checkbox"
                :aria-label="`Conflict key for ${column.spec.name}`"
                :checked="keys.includes(column.id)"
                :disabled="readonly || (!keys.includes(column.id) && (isCollection(column.spec.kind) || !Object.hasOwn(cells, column.id)))"
                @change="toggleKey(column.id)"
              >
              Conflict key
            </label>
            <Button
              v-if="!readonly"
              type="button"
              class="ml-auto"
              size="icon-sm"
              variant="ghost"
              :aria-label="`Remove column ${column.spec.name}`"
              @click="setCell(column.id, 'omit')"
            >
              <X />
            </Button>
          </div>
          <div
            class="flex min-w-0 gap-1"
            :class="expression !== undefined ? 'flex-wrap items-start' : 'items-center'"
          >
            <select
              class="h-8 max-w-[42%] rounded-md border bg-background px-1 text-xs"
              :class="{ 'w-24': expression !== undefined }"
              :aria-label="`Value type for ${column.spec.name}`"
              :disabled="readonly"
              :value="clear.includes(column.id) ? 'clear' : expression !== undefined ? 'expression' : 'set'"
              @change="choose(column.id, $event)"
            >
              <option value="omit">
                Omit
              </option>
              <option value="set">
                {{ columnKindLabel(column.spec) }}
              </option>
              <option
                value="clear"
                :disabled="keys.includes(column.id)"
              >
                Clear value
              </option>
              <option value="expression">
                Expression
              </option>
            </select>
            <ColumnExpression
              v-if="expression !== undefined"
              :node-id="nodeId"
              :run-id="runId"
              :readonly="readonly"
              :label="column.spec.name"
              :model-value="expression"
              :target="target"
              :preview-issue="previewIssue"
              :start-now="startNow === column.id"
              @update:model-value="editExpression(column.id, $event)"
            />
            <TableNodeValue
              v-else-if="Object.hasOwn(cells, column.id)"
              class="min-w-0 flex-1"
              :spec="column.spec"
              :label="column.spec.name"
              :value="cells[column.id]"
              :readonly="readonly"
              @change="setCell(column.id, 'set', $event)"
            />
          </div>
          <Button
            v-if="!readonly && target && cells[column.id] === null"
            class="justify-self-start"
            type="button"
            size="sm"
            variant="outline"
            @click="useCurrentTime(column.id)"
          >
            Use current time
          </Button>
          <Button
            v-if="!readonly && expression === undefined && cells[column.id] === '$now'"
            class="justify-self-start"
            type="button"
            size="sm"
            variant="outline"
            @click="editExpression(column.id, nowTemplate)"
          >
            Use {{ nowTemplate }}
          </Button>
          <p
            v-if="expression !== undefined && !isBareClock(expression, target) && !/\{\{\s*\S.*\}\}/s.test(expression)"
            class="text-xs text-destructive"
          >
            Enter an expression inside double braces.
          </p>
        </template>
      </div>
      <template v-if="!readonly">
        <div
          v-if="adding"
          class="flex items-center gap-1"
        >
          <select
            aria-label="Select column"
            class="h-8 min-w-0 flex-1 rounded-md border bg-background px-2 text-sm"
            value=""
            @change="addColumn"
          >
            <option
              value=""
              disabled
            >
              Select column
            </option>
            <option
              v-for="column in available"
              :key="column.id"
              :value="column.id"
            >
              {{ column.spec?.name }} · {{ columnKindLabel(column.spec) }}
            </option>
          </select>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Cancel adding column"
            @click="adding = false"
          >
            <X />
          </Button>
        </div>
        <Button
          v-else
          type="button"
          variant="ghost"
          size="sm"
          aria-label="Add column"
          :disabled="!available.length"
          @click="adding = true"
        >
          <Plus /> Add column
        </Button>
      </template>
    </template>
  </div>
</template>
