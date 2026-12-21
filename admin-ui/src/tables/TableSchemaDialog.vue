<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { computed, onMounted, ref, watch } from 'vue'

import { errorMessage, loadTableIconChoices, tableClient } from '@/api/client'
import IconPicker from '@/components/IconPicker.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import {
  InternalCheckboxGlyph, InternalColumnSpecSchema, InternalFieldSettingsSchema, UpdateInternalColumnSchema,
  UpdateInternalTableSchema, type EditTableRequest, type InternalColumn, type InternalFieldSettings,
  type InternalTable, type InternalTableSchema, type UpdateInternalTable,
} from '@/gen/wormation/v1/table_pb'
import TableColumnTypePicker from '@/tables/TableColumnTypePicker.vue'
import TableFieldSettings from '@/tables/TableFieldSettings.vue'
import { isText, Kind, selectOptions } from '@/tables/values'

const props = defineProps<{
  table: InternalTable
  action: { kind: 'add' } | { kind: 'table' } | { kind: 'column'; column: InternalColumn }
}>()
const emit = defineEmits<{ close: []; saved: [schema: InternalTableSchema]; reload: [] }>()
const existingSpec = props.action.kind === 'column' ? props.action.column.spec : undefined
const name = ref(props.action.kind === 'table' ? props.table.name : existingSpec?.name ?? '')
const choice = ref<Kind | 'checkbox'>(existingSpec?.kind ?? Kind.VARCHAR)
const kind = computed(() => choice.value === 'checkbox' ? Kind.BOOLEAN : choice.value)
const settings = ref<InternalFieldSettings | undefined>(existingSpec?.settings)
const lockedKeys = new Set(existingSpec ? selectOptions(existingSpec).map(({ key }) => key) : [])
const icon = ref(props.table.icon)
const length = ref<number | string>(255)
const targets = ref<InternalTable[]>([])
const target = ref('')
const label = ref('none')
const labelOptions = ref([{ value: 'none', label: 'Use row ID' }])
const error = ref('')
const conflict = ref(false)
const saving = ref(false)
const title = computed(() => props.action.kind === 'add' ? 'Add column' : props.action.kind === 'table' ? 'Edit table' : 'Edit column')
const targetOptions = computed(() => targets.value.filter((table) => table.id !== props.table.id)
  .map((table) => ({ value: table.id, label: table.name })))

onMounted(async () => {
  if (props.action.kind !== 'add') return
  try {
    const { tables } = await tableClient.listTables({})
    targets.value = tables
  } catch (failure) {
    error.value = errorMessage(failure)
  }
})

watch(choice, (type) => {
  settings.value = type === 'checkbox'
    ? create(InternalFieldSettingsSchema, { presentation: { case: 'checkbox', value: { glyph: InternalCheckboxGlyph.CHECK } } })
    : undefined
})

watch(target, async (id, _, onCleanup) => {
  const abort = new AbortController()
  onCleanup(() => abort.abort())
  label.value = 'none'
  labelOptions.value = [{ value: 'none', label: 'Use row ID' }]
  if (!id) return
  try {
    const { schema } = await tableClient.getTable({ tableId: id }, { signal: abort.signal })
    if (abort.signal.aborted) return
    for (const column of schema?.columns ?? []) {
      if (column.spec && isText(column.spec.kind)) labelOptions.value.push({ value: column.id, label: column.spec.name })
    }
  } catch (failure) {
    if (!abort.signal.aborted) error.value = errorMessage(failure)
  }
})

async function save() {
  saving.value = true
  error.value = ''
  let change: EditTableRequest['change']
  if (props.action.kind === 'table') {
    const iconChange: UpdateInternalTable['iconChange'] | undefined = icon.value === props.table.icon ? undefined
      : icon.value ? { case: 'setIcon', value: icon.value } : { case: 'clearIcon', value: true }
    change = { case: 'updateTable', value: create(UpdateInternalTableSchema, { name: name.value, iconChange }) }
  }
  else if (props.action.kind === 'column') {
    change = { case: 'updateColumn', value: create(UpdateInternalColumnSchema, {
      id: props.action.column.id, name: name.value, settings: settings.value,
    }) }
  } else {
    change = { case: 'addColumn', value: create(InternalColumnSpecSchema, {
      name: name.value, kind: kind.value,
      length: kind.value === Kind.VARCHAR ? Number(length.value) : undefined,
      targetTable: kind.value === Kind.LINK ? target.value : '',
      labelColumn: kind.value === Kind.LINK && label.value !== 'none' ? label.value : '',
      settings: settings.value,
    }) }
  }
  try {
    const { schema } = await tableClient.editTable({ tableId: props.table.id, revision: props.table.revision, change })
    if (schema) emit('saved', schema)
  } catch (failure) {
    error.value = errorMessage(failure)
    conflict.value = ConnectError.from(failure).code === Code.FailedPrecondition
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <Dialog
    :open="true"
    @update:open="(open) => { if (!open && !saving) emit('close') }"
  >
    <DialogContent
      class="max-h-[calc(100dvh-2rem)] overflow-y-auto"
      :class="{ 'sm:max-w-3xl': action.kind !== 'table' }"
    >
      <DialogHeader>
        <DialogTitle>{{ title }}</DialogTitle>
        <DialogDescription>
          {{ action.kind === 'add' ? 'Choose what this column will store. Existing rows start empty.' : 'Changes keep the existing table and column bindings.' }}
        </DialogDescription>
      </DialogHeader>
      <form
        class="space-y-4"
        @submit.prevent="save"
      >
        <Input
          v-model="name"
          aria-label="Name"
          placeholder="Name"
          maxlength="100"
          required
        />
        <IconPicker
          v-if="action.kind === 'table'"
          v-model="icon"
          label="Table icon"
          search-label="Search table icons"
          default-label="Default table icon"
          fallback="table-2"
          :load-choices="loadTableIconChoices"
          :disabled="saving"
        />
        <template v-if="action.kind === 'add'">
          <TableColumnTypePicker
            v-model="choice"
            :disabled="saving"
          />
          <div
            v-if="kind === Kind.VARCHAR"
            class="space-y-1"
          >
            <label
              for="column-length"
              class="text-sm font-medium"
            >Maximum characters</label>
            <Input
              id="column-length"
              v-model="length"
              type="number"
              step="1"
              min="1"
              max="4096"
              required
            />
          </div>
          <template v-if="kind === Kind.LINK">
            <SimpleSelect
              v-model="target"
              :options="targetOptions"
              aria-label="Target table"
              placeholder="Select target table"
            />
            <SimpleSelect
              v-if="target"
              v-model="label"
              :options="labelOptions"
              aria-label="Row label"
            />
          </template>
        </template>
        <TableFieldSettings
          v-if="action.kind !== 'table'"
          :key="kind"
          v-model="settings"
          :kind="kind"
          :locked-keys="lockedKeys"
          :existing="action.kind === 'column'"
          :disabled="saving"
        />
        <p
          v-if="error"
          role="alert"
          class="text-sm text-destructive"
        >
          {{ error }}
        </p>
        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            :disabled="saving"
            @click="emit('close')"
          >
            Cancel
          </Button>
          <Button
            v-if="conflict"
            type="button"
            variant="outline"
            :disabled="saving"
            @click="emit('reload')"
          >
            Reload table
          </Button>
          <Button
            type="submit"
            :disabled="saving || conflict || !name.trim() || (action.kind === 'add' && kind === Kind.LINK && !target)"
          >
            Save
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
