<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { defineAsyncComponent, ref } from 'vue'

import { errorMessage, tableClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import type { InternalColumn, InternalRow } from '@/gen/wormation/v1/table_pb'
import { layoutJson } from '@/lib/jsonLayout'
import TableValueInput from '@/tables/TableValueInput.vue'
import { collectionEntries, controlValue, encodeValue, isCollection, Kind } from '@/tables/values'

const TableCodeEditor = defineAsyncComponent(() => import('@/tables/TableCodeEditor.vue'))
const props = defineProps<{ table: string; columns: InternalColumn[]; row: InternalRow; readOnly?: boolean }>()
const emit = defineEmits<{ close: []; saved: [] }>()
const current = ref(props.row)
const values = ref<Record<string, string>>({})
const empty = ref<Record<string, boolean>>({})
const errors = ref<Record<string, string>>({})
const requestError = ref('')
const loading = ref(false)
const conflict = ref(false)
const unavailable = ref(false)

function displayValue(encoded: string | undefined, kind: Kind) {
  const value = controlValue(encoded, kind)
  return kind === Kind.JSON ? layoutJson(value) : value
}

function reset(row: InternalRow) {
  current.value = row
  values.value = Object.fromEntries(props.columns.map((column) => [
    column.id, displayValue(row.valuesJson[column.id], column.spec?.kind ?? Kind.UNSPECIFIED),
  ]))
  empty.value = Object.fromEntries(props.columns.map((column) => [
    column.id, row.valuesJson[column.id] === undefined,
  ]))
}
reset(props.row)

function isUnchanged(raw: string, original: string, kind: Kind) {
  return kind === Kind.JSON ? layoutJson(raw, 0) === layoutJson(original, 0) : raw === controlValue(original, kind)
}

async function save() {
  if (props.readOnly || loading.value || conflict.value || unavailable.value) return
  errors.value = {}
  requestError.value = ''
  const fields: Record<string, string> = {}
  const clear: string[] = []
  for (const column of props.columns) {
    const original = current.value.valuesJson[column.id]
    if (empty.value[column.id]) {
      if (original !== undefined) clear.push(column.id)
      continue
    }
    if (!column.spec) continue
    try {
      const raw = values.value[column.id] ?? ''
      if (original !== undefined && isUnchanged(raw, original, column.spec.kind)) continue
      fields[column.id] = encodeValue(raw, column.spec.kind)
    } catch (failure) {
      errors.value[column.id] = failure instanceof Error ? failure.message : 'Invalid value.'
    }
  }
  if (Object.keys(errors.value).length) return
  loading.value = true
  try {
    await tableClient.editRow({
      tableId: props.table,
      rowId: current.value.id,
      revision: current.value.revision,
      change: { case: 'update', value: { valuesJson: fields, clear } },
    })
    emit('saved')
  } catch (failure) {
    const code = ConnectError.from(failure).code
    const field = props.columns.find((column) => errorMessage(failure).startsWith(`${column.spec?.name}:`))
    if (field) errors.value[field.id] = errorMessage(failure)
    else requestError.value = errorMessage(failure)
    conflict.value = code === Code.FailedPrecondition
    unavailable.value = code === Code.NotFound
  } finally {
    loading.value = false
  }
}

async function reload() {
  loading.value = true
  try {
    const { row } = await tableClient.getRow({ tableId: props.table, rowId: current.value.id })
    if (!row) return
    reset(row)
    errors.value = {}
    requestError.value = ''
    conflict.value = false
  } catch (failure) {
    requestError.value = errorMessage(failure)
    unavailable.value = ConnectError.from(failure).code === Code.NotFound
  } finally {
    loading.value = false
  }
}
</script>

<template>
  <Dialog
    :open="true"
    @update:open="(open) => { if (!open && !loading) emit('close') }"
  >
    <DialogContent class="max-h-[90vh] overflow-y-auto">
      <DialogHeader>
        <DialogTitle>{{ readOnly ? 'View row' : 'Edit row' }}</DialogTitle>
        <DialogDescription>{{ current.id }}</DialogDescription>
      </DialogHeader>
      <form
        class="space-y-4"
        @submit.prevent="save"
      >
        <p
          v-if="!columns.length"
          class="text-sm text-muted-foreground"
        >
          This table has no user columns.
        </p>
        <div
          v-for="column in columns"
          :key="column.id"
          class="space-y-1"
        >
          <template v-if="column.spec">
            <div class="flex flex-wrap items-center justify-between gap-2">
              <label
                :for="`row-${column.id}`"
                class="text-sm font-medium"
              >{{ column.spec.name }}</label>
              <label
                v-if="!readOnly"
                class="flex items-center gap-2 text-sm text-muted-foreground"
              >
                <input
                  v-model="empty[column.id]"
                  type="checkbox"
                  :aria-label="`Leave ${column.spec.name} empty`"
                >
                Empty
              </label>
            </div>
            <TableCodeEditor
              v-if="column.spec.kind === Kind.JSON && !empty[column.id]"
              :id="`row-${column.id}`"
              :model-value="values[column.id] ?? ''"
              :label="column.spec.name"
              :readonly="readOnly"
              json
              @update:model-value="values[column.id] = $event"
              @save="save"
            />
            <p
              v-else-if="readOnly"
              class="whitespace-pre-wrap break-all text-sm"
            >
              <template v-if="isCollection(column.spec.kind)">
                {{ empty[column.id] ? '' : collectionEntries(column.spec, values[column.id] ?? '').map(item => item.label).join(', ') || 'No selections' }}
              </template>
              <template v-else>
                {{ empty[column.id] ? '—' : values[column.id] }}
              </template>
            </p>
            <TableValueInput
              v-else-if="!empty[column.id]"
              :id="`row-${column.id}`"
              :model-value="values[column.id] ?? ''"
              :label="column.spec.name"
              :spec="column.spec"
              @update:model-value="values[column.id] = $event"
            />
            <p
              v-if="errors[column.id]"
              role="alert"
              class="text-sm text-destructive"
            >
              {{ errors[column.id] }}
            </p>
          </template>
        </div>
        <p
          v-if="requestError"
          role="alert"
          class="text-sm text-destructive"
        >
          {{ requestError }}
        </p>
        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            :disabled="loading"
            @click="emit('close')"
          >
            {{ readOnly ? 'Close' : 'Cancel' }}
          </Button>
          <Button
            v-if="conflict && !unavailable"
            type="button"
            variant="outline"
            :disabled="loading"
            @click="reload"
          >
            Reload row
          </Button>
          <Button
            v-if="!readOnly"
            type="submit"
            :disabled="loading || unavailable || conflict"
          >
            Save
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
