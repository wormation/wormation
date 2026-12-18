<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { Plus, X } from '@lucide/vue'
import SegmentedControl from '@/components/SegmentedControl.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Textarea } from '@/components/ui/textarea'
import { allowMapping, DATA_FIELD } from '../dataMapping'
import { parameterExpression, type Config } from '../schema'
import ColumnExpression from './ColumnExpression.vue'
import { databaseTarget, nowTemplate } from './dateExpressions'
import { InternalColumnKind as Kind } from '@/gen/wormation/v1/table_pb'
import ExpressionModeField from './ExpressionModeField.vue'
import { tableFields, type Field } from './mapping'
import { columnValid, switchWriteMode, writeFields, type WriteField } from './databaseWrite'

const props = defineProps<{ nodeId: string; driver?: string; runId?: string; config: Config; readonly?: boolean }>()
const emit = defineEmits<{ change: [Config] }>()
// Older nodes seeded values with "{}" even before a write was configured.
// Keep an explicitly opened JSON editor visible while its contents are empty.
const editingJson = ref(false)
const updating = computed(() => props.config.operation === 'update')
const json = computed(() => !updating.value && typeof props.config.values === 'string'
  && (editingJson.value || props.config.writeFields !== undefined || !/^\s*(?:\{\s*\})?\s*$/.test(props.config.values)))
watch(() => props.config.values, value => {
  if (typeof value !== 'string') editingJson.value = false
})
const upsert = computed(() => props.config.operation === 'upsert')
const manualKeys = computed(() => upsert.value && parameterExpression(props.config, 'keys') === undefined)
const fields = computed(() => writeFields(props.config.writeFields))
const keys = computed(() => typeof props.config.keys === 'string' && props.config.keys.trim()
  ? props.config.keys.split(',').map(key => key.trim()) : [])
const confirmReset = ref(false)
const manual = ref('')
const adding = ref(false)
const startNow = ref<string>()
const enterName = ref(false)
const catalog = ref<Field[]>()
const loading = ref(false)
const message = ref('')
const dynamic = computed(() => ['namespace', 'relation', 'table'].some(key => parameterExpression(props.config, key) !== undefined))

watch([json, dynamic, () => props.config.credential, () => props.config.namespace, () => props.config.relation, () => props.driver, () => props.readonly],
  async ([isJson, bound, credential, namespace, relation], _, cleanup) => {
    startNow.value = undefined
    catalog.value = undefined
    loading.value = false
    message.value = ''
    confirmReset.value = false
    adding.value = false
    manual.value = ''
    if (isJson || bound || !credential || !namespace || !relation || props.readonly) return
    const controller = new AbortController()
    cleanup(() => controller.abort())
    loading.value = true
    try {
      const result = await tableFields({ id: props.nodeId, name: 'Database', direction: 'target', config: props.config }, controller.signal)
      if (!controller.signal.aborted) catalog.value = result
    } catch (error) {
      if (!controller.signal.aborted) message.value = error instanceof Error ? error.message : 'Could not load columns.'
    } finally {
      if (!controller.signal.aborted) loading.value = false
    }
  }, { immediate: true })

const mapped = computed(() => new Map(fields.value?.map(field => [field.column, field])))
const columns = computed(() => new Map(catalog.value?.map(field => [field.path[0], field])))
const rows = computed(() => Array.from(mapped.value, ([column, field]) => ({ column, meta: columns.value.get(column), field })))
const available = computed(() => Array.from(columns.value).filter(([name, meta]) => !meta.generated && !mapped.value.has(name)))
const missing = computed(() => available.value.filter(([, meta]) => meta.required).map(([name]) => name))
const invalidKeys = computed(() => manualKeys.value && (!keys.value.length || new Set(keys.value).size !== keys.value.length
  || keys.value.some(key => !mapped.value.has(key))))
function valid(column: string) {
  return columnValid(column, props.driver, !props.config.relation && typeof props.config.table === 'string')
}
const canAdd = computed(() => valid(manual.value) && !mapped.value.has(manual.value) && !columns.value.get(manual.value)?.generated && mapped.value.size < 128)

function switchMode(reset = false) {
  const config = { ...props.config }
  if (!json.value) delete config.values
  const next = switchWriteMode(config, reset)
  confirmReset.value = !next
  if (next) {
    editingJson.value = typeof next.values === 'string'
    emit('change', next)
  }
}
function set(column: string, value?: WriteField) {
  if (props.readonly || !fields.value) return
  if (column === startNow.value) startNow.value = undefined
  const next = new Map(mapped.value)
  if (value) next.set(column, value)
  else next.delete(column)
  const config: Config = { ...props.config, writeFields: Array.from(next.values()) }
  delete config.values
  if (!value && keys.value.includes(column)) {
    emit('change', { ...config, keys: keys.value.filter(key => key !== column).join(', ') })
  } else emit('change', config)
}
function useCurrentTime(column: string) {
  const current = mapped.value.get(column)
  if (props.readonly || !current || !('literal' in current) || current.literal !== '') return
  set(column, { column, expression: '{{  }}' })
  startNow.value = column
}
function add() {
  if (!canAdd.value) return
  set(manual.value, { column: manual.value, literal: '' })
  adding.value = false
  manual.value = ''
}
function startAdding() {
  manual.value = ''
  enterName.value = false
  adding.value = true
}
function selectColumn(event: Event) {
  if (!(event.target instanceof HTMLSelectElement)) return
  manual.value = event.target.value
  add()
}
function rename(column: string, field: WriteField, event: Event) {
  if (!(event.target instanceof HTMLSelectElement)) return
  const name = event.target.value
  if (!name || mapped.value.has(name) || columns.value.get(name)?.generated) return
  const config: Config = { ...props.config, writeFields: fields.value?.map(item => item.column === column ? { ...field, column: name } : item) }
  if (manualKeys.value && keys.value.includes(column)) {
    config.keys = keys.value.map(key => key === column ? name : key).join(', ')
  }
  emit('change', config)
}
function toggleKey(column: string) {
  const selected = new Set(keys.value)
  if (selected.has(column)) selected.delete(column)
  else selected.add(column)
  emit('change', { ...props.config, keys: Array.from(selected).join(', ') })
}
function kind(field: WriteField) {
  if ('expression' in field) return 'expression'
  if (field.literal === null) return 'null'
  return typeof field.literal === 'boolean' ? String(field.literal) : typeof field.literal
}
function choose(column: string, event: Event) {
  if (!(event.target instanceof HTMLSelectElement)) return
  const mode = event.target.value
  if (mode === 'omit') set(column)
  else if (mode === 'expression') set(column, { column, expression: '{{  }}' })
  else set(column, { column, literal: mode === 'null' ? null : mode === 'number' ? 0 : mode === 'string' ? '' : mode === 'true' })
}
function numberInput(column: string, event: Event) {
  const input = event.target
  if (!(input instanceof HTMLInputElement)) return
  const literal = input.valueAsNumber
  if (!Number.isFinite(literal) || (Number.isInteger(literal) && !Number.isSafeInteger(literal))) {
    input.setCustomValidity('Enter a number within the safe range, or choose Omit.')
    return
  }
  input.setCustomValidity('')
  set(column, { column, literal })
}
function restoreNumber(event: Event, previous: number) {
  const input = event.target
  if (input instanceof HTMLInputElement && !input.validity.valid) {
    input.value = String(previous)
    input.setCustomValidity('')
  }
}
function drop(column: string, event: DragEvent) {
  const expression = event.dataTransfer?.getData(DATA_FIELD)
  if (!expression || props.readonly) return
  event.preventDefault()
  event.stopPropagation()
  set(column, { column, expression })
}
</script>

<template>
  <div class="grid min-w-0 gap-2">
    <div class="flex flex-wrap items-center justify-between gap-1">
      <span class="text-sm font-medium">Column values</span>
      <SegmentedControl
        v-if="!readonly && !updating"
        aria-label="Column values"
        :model-value="json ? 'json' : 'fields'"
        :options="[{ value: 'fields', label: 'Fields' }, { value: 'json', label: 'JSON' }]"
        @update:model-value="switchMode()"
      />
    </div>
    <div
      v-if="confirmReset"
      class="space-y-1 text-xs"
      role="alert"
    >
      <p>Only static text, numbers, booleans and null can be converted safely. Reset column values and conflict keys to switch?</p>
      <Button
        type="button"
        size="sm"
        variant="outline"
        @click="confirmReset = false"
      >
        Cancel
      </Button>
      <Button
        type="button"
        size="sm"
        variant="destructive"
        @click="switchMode(true)"
      >
        Reset and switch
      </Button>
    </div>
    <p
      v-if="json && config.writeFields !== undefined"
      class="text-xs text-destructive"
    >
      Both formats are configured. Remove one in the node JSON.
    </p>
    <ExpressionModeField
      v-if="json"
      :input-id="`${nodeId}-values`"
      :node-id="nodeId"
      :run-id="runId"
      :readonly="readonly"
      label="Column values (JSON object)"
      :model-value="config.values"
      @update:model-value="editingJson = true; emit('change', { ...config, values: $event })"
    >
      <template #default="{ value, update }">
        <Textarea
          :id="`${nodeId}-values`"
          aria-label="Column values (JSON object)"
          class="font-mono text-xs"
          rows="4"
          :model-value="String(value)"
          @update:model-value="update"
        />
      </template>
    </ExpressionModeField>
    <p
      v-else-if="!fields"
      class="text-xs text-destructive"
    >
      Invalid or duplicate column mappings. Correct writeFields in the node JSON.
    </p>
    <template v-else>
      <p
        class="text-xs text-muted-foreground"
        role="status"
      >
        {{ loading ? 'Loading columns…' : message || 'Add only the columns you want to write. Type a value or drop an input field.' }}
      </p>
      <div class="divide-y">
        <div
          v-for="{ column, meta, field } in rows"
          :key="column"
          class="grid min-w-0 gap-1 py-2"
        >
          <div
            class="flex min-w-0 items-center gap-x-2 text-xs"
            :class="'expression' in field ? 'rounded-md bg-muted/80 px-1.5 py-0.5' : 'flex-wrap'"
          >
            <select
              v-if="catalog && !readonly"
              :aria-label="`Column ${column}`"
              class="min-w-0 flex-1 rounded-md px-2 text-sm"
              :class="'expression' in field ? 'h-7 bg-transparent font-semibold hover:bg-background focus:bg-background' : 'h-8 border bg-background'"
              :title="column"
              :value="column"
              @change="rename(column, field, $event)"
            >
              <option :value="column">
                {{ column }}
              </option>
              <option
                v-for="[name] in available"
                :key="name"
                :value="name"
              >
                {{ name }}
              </option>
            </select>
            <strong
              v-else
              class="min-w-0 flex-1 break-all font-mono"
              :class="{ truncate: 'expression' in field }"
              :title="column"
            >{{ column }}</strong>
            <span
              v-if="meta"
              class="text-muted-foreground"
              :class="{ 'max-w-[35%] truncate': 'expression' in field }"
              :title="meta.type"
            >{{ meta.type }}{{ meta.generated ? ' · Generated' : meta.hasDefault ? ' · DB default' : meta.required ? ' · Required' : meta.nullable ? ' · Nullable' : '' }}</span>
            <label
              v-if="manualKeys && !meta?.generated"
              class="ml-auto flex shrink-0 items-center gap-1"
            >
              <input
                type="checkbox"
                :aria-label="`Conflict key ${column}`"
                :checked="keys.includes(column)"
                :disabled="column.includes(',') || column.trim() !== column"
                @change="toggleKey(column)"
              >
              Conflict key
            </label>
            <Button
              v-if="!readonly"
              type="button"
              size="icon-sm"
              variant="ghost"
              :aria-label="`Remove column ${column}`"
              @click="set(column)"
            >
              <X />
            </Button>
          </div>
          <div
            v-if="!meta?.generated"
            class="flex min-w-0 gap-1"
            :class="'expression' in field ? 'flex-wrap items-start' : 'items-center'"
            @dragover="allowMapping($event, !readonly)"
            @drop="drop(column, $event)"
          >
            <select
              class="h-8 rounded-md border bg-background px-1 text-xs"
              :aria-label="`Value type for ${column}`"
              :value="kind(field)"
              @change="choose(column, $event)"
            >
              <option value="omit">
                Omit
              </option>
              <option value="string">
                Text
              </option>
              <option value="number">
                Number
              </option>
              <option value="true">
                True
              </option>
              <option value="false">
                False
              </option>
              <option value="null">
                NULL
              </option>
              <option value="expression">
                Expression
              </option>
            </select>
            <ColumnExpression
              v-if="'expression' in field"
              :node-id="nodeId"
              :run-id="runId"
              :readonly="readonly"
              :label="column"
              :target="databaseTarget(driver, meta?.type)"
              :start-now="startNow === column"
              :model-value="field.expression"
              @update:model-value="set(column, { column, expression: $event })"
            />
            <input
              v-else-if="typeof field.literal === 'number'"
              :aria-label="column"
              class="h-8 min-w-0 flex-1 rounded-md border bg-transparent px-3 text-sm invalid:border-destructive"
              type="number"
              step="any"
              :value="field.literal"
              @input="numberInput(column, $event)"
              @blur="restoreNumber($event, field.literal)"
            >
            <Input
              v-else-if="typeof field.literal === 'string'"
              :aria-label="column"
              class="h-8 min-w-0"
              placeholder="Type text or drop a field"
              :model-value="field.literal"
              @update:model-value="set(column, { column, literal: String($event) })"
            />
          </div>
          <Button
            v-if="!readonly && !meta?.generated && 'literal' in field && field.literal === '' && databaseTarget(driver, meta?.type)?.kind === Kind.TIMESTAMP"
            class="justify-self-start"
            type="button"
            size="sm"
            variant="outline"
            @click="useCurrentTime(column)"
          >
            Use current time
          </Button>
          <Button
            v-if="!readonly && !meta?.generated && 'literal' in field && field.literal === '$now'"
            class="justify-self-start"
            type="button"
            size="sm"
            variant="outline"
            @click="set(column, { column, expression: nowTemplate })"
          >
            Use {{ nowTemplate }}
          </Button>
          <p
            v-if="!valid(column)"
            class="text-xs text-destructive"
          >
            Invalid column name.
          </p>
          <p
            v-else-if="catalog && !meta"
            class="text-xs text-destructive"
          >
            Not found in this table. Check the column name.
          </p>
          <p
            v-else-if="meta?.generated"
            class="text-xs text-destructive"
          >
            Remove this generated column.
          </p>
          <p
            v-else-if="meta?.nullable === false && kind(field) === 'null'"
            class="text-xs text-destructive"
          >
            This column cannot be NULL.
          </p>
          <p
            v-else-if="'expression' in field && !/\{\{\s*\S.*\}\}/s.test(field.expression)"
            class="text-xs text-destructive"
          >
            Enter an expression inside double braces.
          </p>
        </div>
      </div>
      <template v-if="!readonly">
        <div
          v-if="adding"
          class="grid gap-1"
        >
          <div class="flex items-center gap-1">
            <select
              v-if="!enterName && (catalog || loading)"
              aria-label="Select column"
              class="h-8 min-w-0 flex-1 rounded-md border bg-background px-2 text-sm"
              value=""
              @change="selectColumn"
            >
              <option
                value=""
                disabled
              >
                {{ !loading && !available.length ? 'No more writable columns' : 'Select column' }}
              </option>
              <option
                v-for="[name, meta] in available"
                :key="name"
                :value="name"
              >
                {{ name }} · {{ meta.type }}{{ meta.required ? ' · Required' : meta.hasDefault ? ' · DB default' : '' }}
              </option>
            </select>
            <template v-else>
              <Input
                v-model="manual"
                class="h-8 min-w-0"
                aria-label="Column name"
                placeholder="Column name"
                @keydown.enter.prevent="add"
              />
              <Button
                type="button"
                variant="outline"
                size="sm"
                :disabled="!canAdd"
                @click="add"
              >
                Add
              </Button>
            </template>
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
          <button
            v-if="catalog || loading"
            type="button"
            class="justify-self-start text-xs text-muted-foreground hover:underline"
            @click="enterName = !enterName"
          >
            {{ enterName ? 'Select column' : 'Enter column name manually' }}
          </button>
        </div>
        <Button
          v-else
          type="button"
          variant="ghost"
          size="sm"
          aria-label="Add column"
          class="justify-self-start"
          :disabled="mapped.size >= 128"
          @click="startAdding"
        >
          <Plus /> Add column
        </Button>
      </template>
      <p
        v-if="!updating && missing.length"
        class="break-words text-xs text-destructive"
      >
        Required columns: {{ missing.join(', ') }}
      </p>
      <p
        v-if="fields.length > 128"
        class="text-xs text-muted-foreground"
      >
        Set 1 to 128 column values.
      </p>
      <p
        v-if="invalidKeys"
        class="text-xs text-destructive"
      >
        Choose distinct conflict keys from the mapped columns.
      </p>
    </template>
  </div>
</template>
