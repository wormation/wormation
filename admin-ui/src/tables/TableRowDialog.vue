<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { ChevronLeft, ChevronRight } from '@lucide/vue'
import { computed, defineAsyncComponent, nextTick, onMounted, ref, useTemplateRef, watch } from 'vue'

import { errorMessage, tableClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { useConfirm } from '@/composables/useConfirm'
import type { InternalColumn, InternalRow } from '@/gen/wormation/v1/table_pb'
import { layoutJson } from '@/lib/jsonLayout'
import TableValueInput from '@/tables/TableValueInput.vue'
import { collectionEntries, controlValue, encodeValue, isCollection, Kind } from '@/tables/values'

const loadCodeEditor = () => import('@/tables/TableCodeEditor.vue')
const TableCodeEditor = defineAsyncComponent(loadCodeEditor)
const props = defineProps<{
  table: string
  columns: InternalColumn[]
  /** The record to show. Without one, the form adds records. */
  row?: InternalRow
  readOnly?: boolean
  /** Position in the grid. Records outside the loaded page have none and cannot be browsed. */
  position?: { number: number; previous: boolean; next: boolean }
  /** Changes `row` to its neighbor. Rejects if that record cannot be loaded. */
  browse?: (step: -1 | 1) => Promise<void>
}>()
const emit = defineEmits<{ close: []; saved: [row: InternalRow] }>()
const confirm = useConfirm()
const adding = !props.row
const current = ref<InternalRow>()
const values = ref<Record<string, string>>({})
const empty = ref<Record<string, boolean>>({})
const errors = ref<Record<string, string>>({})
// Changing a key replaces the input, with its partial text and undo history.
const inputKeys = ref<Record<string, number>>({})
const requestError = ref('')
const status = ref('')
const loading = ref(false)
const conflict = ref(false)
const unavailable = ref(false)
const fields = useTemplateRef<HTMLElement>('fields')
const title = computed(() => props.readOnly ? 'View record' : current.value ? 'Edit record' : 'Add record')
const description = computed(() => {
  if (!current.value) return 'Fields you leave untouched stay empty.'
  return props.position ? `Row ${props.position.number} · ${current.value.id}` : current.value.id
})

function kindOf(column: InternalColumn) {
  return column.spec?.kind ?? Kind.UNSPECIFIED
}

function setValues(row: InternalRow | undefined) {
  current.value = row
  for (const column of props.columns) {
    const encoded = row?.valuesJson[column.id]
    const value = controlValue(encoded, kindOf(column))
    values.value[column.id] = kindOf(column) === Kind.JSON ? layoutJson(value) : value
    empty.value[column.id] = encoded === undefined
  }
  errors.value = {}
  requestError.value = ''
  conflict.value = false
  unavailable.value = false
}

function renewInput(id: string) {
  inputKeys.value[id] = (inputKeys.value[id] ?? 0) + 1
}

function show(row: InternalRow | undefined) {
  setValues(row)
  status.value = ''
  for (const { id } of props.columns) renewInput(id)
}
show(props.row)
watch(() => props.row?.id, () => show(props.row))

function fieldElement(id: string) {
  return fields.value?.querySelector<HTMLElement>(`[data-field="${CSS.escape(id)}"]`)
}

function invalidInput(id: string) {
  return fieldElement(id)?.querySelector<HTMLInputElement>('input:invalid')
}

function focusField(id: string | undefined) {
  if (id) fieldElement(id)?.querySelector<HTMLElement>('[data-value] :is(input, textarea, select, button, [contenteditable=true])')?.focus()
}

async function focusFirstField() {
  const [first] = props.columns
  if (first?.spec?.kind === Kind.JSON) await loadCodeEditor()
  await nextTick()
  focusField(first?.id)
}
onMounted(() => { if (!props.readOnly) void focusFirstField() })

function setValue(id: string, value: string) {
  values.value[id] = value
  empty.value[id] = false
  status.value = ''
}

async function clear(id: string) {
  values.value[id] = ''
  empty.value[id] = true
  errors.value = Object.fromEntries(Object.entries(errors.value).filter(([column]) => column !== id))
  status.value = ''
  renewInput(id)
  await nextTick()
  focusField(id)
}

function isChanged(column: InternalColumn) {
  const original = current.value?.valuesJson[column.id]
  if (empty.value[column.id]) return original !== undefined
  if (original === undefined) return true
  const raw = values.value[column.id] ?? ''
  return kindOf(column) === Kind.JSON
    ? layoutJson(raw, 0) !== layoutJson(original, 0)
    : raw !== controlValue(original, kindOf(column))
}

function isDirty() {
  return !props.readOnly && props.columns.some((column) => isChanged(column) || invalidInput(column.id))
}

async function mayDiscard() {
  return !isDirty() || await confirm({
    title: 'Discard changes',
    message: 'Discard your unsaved changes to this record?',
    confirmLabel: 'Discard',
    destructive: true,
  })
}

async function close() {
  if (!loading.value && await mayDiscard()) emit('close')
}

async function move(step: -1 | 1) {
  if (loading.value || !props.browse || !(step < 0 ? props.position?.previous : props.position?.next)) return
  if (!await mayDiscard()) return
  loading.value = true
  requestError.value = ''
  try {
    await props.browse(step)
  } catch (failure) {
    const label = step < 0 ? 'Previous' : 'Next'
    requestError.value = `Could not load the ${label.toLowerCase()} record. Choose ${label} to try again. ${errorMessage(failure)}`
  } finally {
    loading.value = false
  }
}

function collect() {
  const patch = { valuesJson: {} as Record<string, string>, clear: [] as string[] }
  const failures: Record<string, string> = {}
  for (const column of props.columns) {
    if (!column.spec) continue
    const invalid = invalidInput(column.id)
    if (invalid) {
      failures[column.id] = isCollection(column.spec.kind) ? invalid.title : 'Enter a valid value for this column.'
    } else if (isChanged(column)) {
      if (empty.value[column.id]) {
        patch.clear.push(column.id)
        continue
      }
      try {
        patch.valuesJson[column.id] = encodeValue(values.value[column.id] ?? '', column.spec.kind)
      } catch (failure) {
        failures[column.id] = failure instanceof Error ? failure.message : 'Invalid value.'
      }
    }
  }
  errors.value = failures
  return Object.keys(failures).length ? undefined : patch
}

/** A create that fails for another reason may still have reached the server. */
function wasRejected(code: Code) {
  return [
    Code.InvalidArgument, Code.FailedPrecondition, Code.AlreadyExists, Code.NotFound, Code.ResourceExhausted,
    Code.PermissionDenied, Code.Unauthenticated, Code.Unimplemented,
  ].includes(code)
}

function reportFailure(failure: unknown) {
  const message = errorMessage(failure)
  const field = props.columns.find((column) => message.startsWith(`${column.spec?.name}:`))
  if (field) {
    errors.value = { [field.id]: message }
    return
  }
  const { code } = ConnectError.from(failure)
  requestError.value = current.value || wasRejected(code)
    ? message
    : `The record may have been saved. Check the table before you save again. ${message}`
  conflict.value = !!current.value && code === Code.FailedPrecondition
  unavailable.value = code === Code.NotFound
}

async function save(another = false) {
  if (props.readOnly || loading.value || conflict.value || unavailable.value) return
  requestError.value = ''
  status.value = ''
  const patch = collect()
  if (!patch) {
    await nextTick()
    focusField(props.columns.find(({ id }) => errors.value[id])?.id)
    return
  }
  const existing = current.value
  const unchanged = existing && !Object.keys(patch.valuesJson).length && !patch.clear.length
  if (!unchanged) {
    const focused = document.activeElement
    loading.value = true
    try {
      const { row } = await tableClient.editRow({
        tableId: props.table,
        ...(existing
          ? { rowId: existing.id, revision: existing.revision, change: { case: 'update', value: patch } }
          : { change: { case: 'create', value: patch } }),
      })
      if (!row) throw new Error('The server did not return the saved record.')
      setValues(row)
      emit('saved', row)
    } catch (failure) {
      reportFailure(failure)
    } finally {
      loading.value = false
    }
    // The browser drops the focus while the controls are disabled.
    await nextTick()
    const failed = props.columns.find(({ id }) => errors.value[id])
    if (failed) focusField(failed.id)
    else if (focused instanceof HTMLElement) focused.focus()
    if (failed || requestError.value) return
  }
  if (another) {
    show(undefined)
    await focusFirstField()
  }
  status.value = unchanged ? (another ? '' : 'No changes to save') : 'Saved'
}

async function reload() {
  const existing = current.value
  if (!existing || loading.value) return
  if (isDirty() && !await confirm({
    title: 'Reload row',
    message: 'Replace your unsaved changes with the latest values of this record?',
    confirmLabel: 'Reload row',
    destructive: true,
  })) return
  loading.value = true
  try {
    const { row } = await tableClient.getRow({ tableId: props.table, rowId: existing.id })
    if (!row) return
    show(row)
    emit('saved', row)
  } catch (failure) {
    requestError.value = errorMessage(failure)
    unavailable.value = ConnectError.from(failure).code === Code.NotFound
  } finally {
    loading.value = false
  }
  if (!unavailable.value) await focusFirstField()
}

function saveWithShortcut(event: KeyboardEvent) {
  if (event.key !== 'Enter' || !(event.ctrlKey || event.metaKey) || event.isComposing || event.defaultPrevented) return
  event.preventDefault()
  void save()
}
</script>

<template>
  <Dialog
    :open="true"
    @update:open="(open) => { if (!open) close() }"
  >
    <DialogContent
      class="flex max-h-[90dvh] flex-col gap-0 overflow-hidden p-0 sm:max-w-2xl"
      @open-auto-focus="!readOnly && $event.preventDefault()"
      @keydown="saveWithShortcut"
    >
      <header class="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b py-3 ps-4 pe-12 sm:ps-6">
        <div class="min-w-0">
          <DialogTitle>{{ title }}</DialogTitle>
          <DialogDescription class="mt-1 text-xs wrap-anywhere">
            {{ description }}
          </DialogDescription>
        </div>
        <!-- aria-disabled keeps the focus on the button at the first and last record. -->
        <div
          v-if="position && browse"
          class="flex gap-1"
        >
          <Button
            type="button"
            variant="outline"
            size="sm"
            class="aria-disabled:opacity-50"
            :aria-disabled="loading || !position.previous"
            @click="move(-1)"
          >
            <ChevronLeft aria-hidden="true" /> Previous
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            class="aria-disabled:opacity-50"
            :aria-disabled="loading || !position.next"
            @click="move(1)"
          >
            Next <ChevronRight aria-hidden="true" />
          </Button>
        </div>
      </header>
      <form
        class="flex min-h-0 flex-1 flex-col"
        novalidate
        @submit.prevent="save()"
      >
        <div
          ref="fields"
          class="min-h-0 flex-1 space-y-4 overflow-y-auto px-4 py-4 sm:px-6"
          :inert="loading"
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
            :data-field="column.id"
            :role="kindOf(column) === Kind.LINK ? 'group' : undefined"
            :aria-label="kindOf(column) === Kind.LINK ? column.spec?.name : undefined"
          >
            <template v-if="column.spec">
              <div class="flex min-h-6 items-center justify-between gap-2">
                <label
                  :for="`row-${column.id}`"
                  class="min-w-0 text-sm font-medium wrap-anywhere"
                >{{ column.spec.name }}</label>
                <span
                  v-if="empty[column.id]"
                  class="text-xs text-muted-foreground"
                >Empty</span>
                <Button
                  v-else-if="!readOnly"
                  type="button"
                  variant="ghost"
                  size="sm"
                  class="h-6 px-2 text-xs text-muted-foreground"
                  :aria-label="`Clear ${column.spec.name}`"
                  @click="clear(column.id)"
                >
                  Clear
                </Button>
              </div>
              <div
                :key="inputKeys[column.id]"
                data-value
              >
                <TableCodeEditor
                  v-if="column.spec.kind === Kind.JSON && !(readOnly && empty[column.id])"
                  :id="`row-${column.id}`"
                  :model-value="values[column.id] ?? ''"
                  :label="column.spec.name"
                  :readonly="readOnly"
                  json
                  @update:model-value="setValue(column.id, $event)"
                  @save="save()"
                />
                <p
                  v-else-if="readOnly"
                  class="whitespace-pre-wrap break-all text-sm"
                >
                  <template v-if="empty[column.id]">
                    —
                  </template>
                  <template v-else-if="isCollection(column.spec.kind)">
                    {{ collectionEntries(column.spec, values[column.id] ?? '').map(item => item.label).join(', ') || 'No selections' }}
                  </template>
                  <template v-else>
                    {{ values[column.id] }}
                  </template>
                </p>
                <TableValueInput
                  v-else
                  :id="`row-${column.id}`"
                  :model-value="values[column.id] ?? ''"
                  :label="column.spec.name"
                  :spec="column.spec"
                  @update:model-value="setValue(column.id, $event)"
                />
              </div>
              <p
                v-if="errors[column.id]"
                role="alert"
                class="text-sm text-destructive"
              >
                {{ errors[column.id] }}
              </p>
            </template>
          </div>
        </div>
        <footer class="shrink-0 space-y-2 border-t px-4 py-3 sm:px-6">
          <p
            v-if="requestError"
            role="alert"
            class="max-h-24 overflow-y-auto text-sm wrap-anywhere text-destructive"
          >
            {{ requestError }}
          </p>
          <div class="flex flex-wrap items-center justify-end gap-2">
            <span
              role="status"
              class="me-auto text-sm text-muted-foreground"
            >{{ loading ? 'Please wait…' : status }}</span>
            <Button
              type="button"
              variant="outline"
              :disabled="loading"
              @click="close"
            >
              Close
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
              v-if="adding && !readOnly"
              type="button"
              variant="outline"
              :disabled="loading || unavailable || conflict"
              @click="save(true)"
            >
              Save and new
            </Button>
            <Button
              v-if="!readOnly"
              type="submit"
              :disabled="loading || unavailable || conflict"
            >
              Save
            </Button>
          </div>
        </footer>
      </form>
    </DialogContent>
  </Dialog>
</template>
