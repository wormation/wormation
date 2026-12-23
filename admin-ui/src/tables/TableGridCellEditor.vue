<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { Check, Eraser, LoaderCircle, Maximize2, X } from '@lucide/vue'
import { computed, defineAsyncComponent, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'

import { errorMessage, tableClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { useConfirm } from '@/composables/useConfirm'
import type { InternalColumnSpec, InternalRow } from '@/gen/wormation/v1/table_pb'
import { layoutJson } from '@/lib/jsonLayout'
import TableValueInput from '@/tables/TableValueInput.vue'
import { controlValue, encodeValue, isCollection, isLongValue, Kind } from '@/tables/values'

const TableValueDialog = defineAsyncComponent(() => import('@/tables/TableValueDialog.vue'))
const props = defineProps<{
  tableId: string
  row: InternalRow
  columnId: string
  spec: InternalColumnSpec
  expand?: boolean
}>()
const emit = defineEmits<{
  close: []
  save: [clear?: boolean]
  move: [direction: -1 | 1]
  reloaded: [row: InternalRow]
  refreshed: [row: InternalRow]
}>()
type CommitResult = { status: 'blocked' } | { status: 'unchanged' } | { status: 'saved'; row: InternalRow }
const encoded = computed(() => props.row.valuesJson[props.columnId])
const draft = ref(controlValue(encoded.value, props.spec.kind))
const touched = ref(false)
const error = ref('')
const busy = ref(false)
const conflict = ref(false)
const missing = ref(false)
const confirm = useConfirm()
const expanded = ref(false)
let revision = props.row.revision
const field = ref<HTMLFieldSetElement>()
const reloadButton = ref<HTMLButtonElement>()
const abort = new AbortController()
onBeforeUnmount(() => abort.abort())

function focusValue() {
  field.value?.querySelector<HTMLElement>('input, textarea, select, button')?.focus()
}

onMounted(() => props.expand ? openDialog() : focusValue())

function openDialog() {
  if (busy.value || expanded.value || !isLongValue(props.spec.kind)) return
  // Changing the layout alone is not an edit.
  if (props.spec.kind === Kind.JSON) draft.value = layoutJson(draft.value)
  expanded.value = true
}

function isUnchanged(updated: string | undefined) {
  if (updated === undefined || encoded.value === undefined || props.spec.kind !== Kind.JSON) return updated === encoded.value
  return layoutJson(updated, 0) === layoutJson(encoded.value, 0)
}

function isDirty() {
  if (!touched.value) return false
  try {
    return !isUnchanged(encodeValue(draft.value, props.spec.kind))
  } catch {
    return true
  }
}

async function closeDialog() {
  if (busy.value) return
  if (isDirty() && !await confirm({
    title: 'Discard changes',
    message: `Discard your changes to “${props.spec.name}”?`,
    confirmLabel: 'Discard',
    destructive: true,
  })) return
  emit('close')
}

function move(event: KeyboardEvent) {
  if (conflict.value || missing.value || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return
  event.preventDefault()
  emit('move', event.shiftKey ? -1 : 1)
}

async function commit(clear = false): Promise<CommitResult> {
  if (busy.value || conflict.value || missing.value) return { status: 'blocked' }
  busy.value = true
  error.value = ''
  try {
    const invalid = field.value?.querySelector<HTMLInputElement>('input:invalid')
    if (!clear && invalid) {
      throw new Error(isCollection(props.spec.kind) ? invalid.title : 'Enter a valid value for this column.')
    }
    if (!clear && !touched.value) return { status: 'unchanged' }
    const updated = clear ? undefined : encodeValue(draft.value, props.spec.kind)
    if (isUnchanged(updated) && revision === props.row.revision) return { status: 'unchanged' }
    const { row } = await tableClient.editRow({
      tableId: props.tableId, rowId: props.row.id, revision,
      change: {
        case: 'update',
        value: updated === undefined ? { clear: [props.columnId] } : { valuesJson: { [props.columnId]: updated } },
      },
    }, { signal: abort.signal })
    if (row && !abort.signal.aborted) return { status: 'saved', row }
  } catch (failure) {
    if (abort.signal.aborted) return { status: 'blocked' }
    error.value = errorMessage(failure)
    const code = ConnectError.from(failure).code
    conflict.value = code === Code.FailedPrecondition
    missing.value = code === Code.NotFound
  } finally {
    busy.value = false
  }
  await nextTick()
  if (expanded.value) return { status: 'blocked' }
  if (conflict.value) reloadButton.value?.focus()
  else focusValue()
  return { status: 'blocked' }
}

async function reload() {
  if (busy.value) return
  if (expanded.value && isDirty() && !await confirm({
    title: 'Reload row',
    message: 'Replace your unsaved text with the latest value of this cell?',
    confirmLabel: 'Reload row',
    destructive: true,
  })) return
  busy.value = true
  try {
    const { row } = await tableClient.getRow({
      tableId: props.tableId, rowId: props.row.id,
    }, { signal: abort.signal })
    if (!row || abort.signal.aborted) return
    if (!expanded.value) {
      emit('reloaded', row)
      return
    }
    // Keep the dialog open with the latest value.
    revision = row.revision
    const latest = controlValue(row.valuesJson[props.columnId], props.spec.kind)
    draft.value = props.spec.kind === Kind.JSON ? layoutJson(latest) : latest
    touched.value = false
    conflict.value = false
    error.value = ''
    emit('refreshed', row)
  } catch (failure) {
    if (abort.signal.aborted) return
    error.value = errorMessage(failure)
    missing.value = ConnectError.from(failure).code === Code.NotFound
  } finally {
    busy.value = false
  }
}

defineExpose({ commit })
</script>

<template>
  <form
    class="w-full min-w-0"
    novalidate
    @submit.prevent="emit('save')"
    @keydown.esc.stop="!busy && !$event.isComposing && emit('close')"
    @keydown.ctrl.enter.prevent="emit('save')"
    @keydown.meta.enter.prevent="emit('save')"
    @keydown.shift.f2.prevent="openDialog"
  >
    <div
      class="flex min-h-9 items-start"
      :class="{ 'flex-col items-stretch': isCollection(spec.kind) }"
    >
      <fieldset
        ref="field"
        class="min-w-0 flex-1"
        :class="isCollection(spec.kind) ? 'w-full' : 'sheet-value'"
        :disabled="busy || missing"
        @keydown.tab="move"
      >
        <TableValueInput
          :model-value="draft"
          :spec="spec"
          :label="spec.name"
          @update:model-value="draft = $event; touched = true"
        />
      </fieldset>
      <div class="flex shrink-0 items-center gap-px py-1 pe-1">
        <Button
          v-if="isLongValue(spec.kind)"
          type="button"
          size="icon"
          variant="ghost"
          class="size-7 text-muted-foreground"
          aria-label="Open editor"
          title="Open editor (Shift+F2)"
          :disabled="busy || conflict || missing"
          @click="openDialog"
        >
          <Maximize2 />
        </Button>
        <Button
          v-if="encoded !== undefined && !conflict && !missing"
          type="button"
          size="icon"
          variant="ghost"
          class="size-7 text-muted-foreground"
          aria-label="Clear cell"
          title="Clear cell"
          :disabled="busy"
          @click="emit('save', true)"
        >
          <Eraser />
        </Button>
        <Button
          type="button"
          size="icon"
          variant="ghost"
          class="size-7 text-muted-foreground"
          aria-label="Cancel edit"
          title="Cancel edit (Esc)"
          :disabled="busy"
          @click="emit('close')"
        >
          <X />
        </Button>
        <Button
          type="submit"
          size="icon"
          variant="ghost"
          class="size-7 text-primary-text"
          aria-label="Save cell"
          title="Save cell"
          :disabled="busy || conflict || missing"
        >
          <LoaderCircle
            v-if="busy"
            class="motion-safe:animate-spin"
          />
          <Check v-else />
        </Button>
      </div>
    </div>
    <TableValueDialog
      v-if="expanded"
      :model-value="draft"
      :name="spec.name"
      :json="spec.kind === Kind.JSON"
      :busy="busy"
      :error="error"
      :clearable="encoded !== undefined"
      :conflict="conflict"
      :missing="missing"
      @update:model-value="draft = $event; touched = true"
      @save="emit('save', $event)"
      @reload="reload"
      @close="closeDialog"
    />
    <div
      v-if="error && !expanded"
      class="space-y-1.5 px-2.5 pb-2"
    >
      <p
        role="alert"
        class="whitespace-normal break-words text-xs text-destructive"
      >
        {{ error }}
      </p>
      <button
        v-if="conflict && !missing"
        ref="reloadButton"
        type="button"
        class="rounded-sm text-xs font-medium text-primary-text underline underline-offset-2 focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-50"
        :disabled="busy"
        @click="reload"
      >
        Reload row
      </button>
    </div>
  </form>
</template>

<style scoped>
.sheet-value :deep(input),
.sheet-value :deep(textarea),
.sheet-value :deep(button) {
  width: 100%;
  min-width: 0;
  height: 2.25rem;
  border: 0;
  border-radius: 0;
  background: transparent;
  padding-inline: 0.625rem;
  box-shadow: none;
  outline: none;
  color: inherit;
  font-size: inherit;
}

.sheet-value :deep(textarea) {
  display: block;
  min-height: 2.25rem;
  max-height: 12rem;
  padding-block: 0.45rem;
}
</style>
