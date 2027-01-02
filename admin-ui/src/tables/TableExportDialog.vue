<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { onBeforeUnmount, onMounted, ref, shallowRef } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, tableClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { TableExportScope as Scope, type InternalRowSort, type InternalTable } from '@/gen/wormation/v1/table_pb'
import type { GridFilters } from './gridFilters'
import { tableLocation } from './tableChoices'
import { csvFilename, saveCsv } from './tableExport'

const props = defineProps<{ table: InternalTable; filters: GridFilters; sort: InternalRowSort[] }>()
const emit = defineEmits<{ close: [] }>()
const scope = ref(Scope.CURRENT_VIEW)
const delimiter = ref(',')
const protect = ref(true)
const folder = ref(props.table.folderId ? '' : 'Unfiled')
const lookup = new AbortController()
const pending = shallowRef<AbortController>()
const rows = ref(0)
const error = ref('')

onMounted(async () => {
  const id = props.table.folderId
  if (!id) return
  try {
    const { folders, tables } = await tableClient.listTables({ includeFolders: true }, { signal: lookup.signal })
    const current = tables.find(t => t.id === props.table.id)
    if (!current || current.folderId !== id || current.revision !== props.table.revision) {
      error.value = 'The table changed. Refresh it before exporting.'
      return
    }
    folder.value = tableLocation(id, folders.find(f => f.id === id)?.path)
  } catch {
    if (!lookup.signal.aborted) error.value = 'Could not load the folder. Reopen this dialog to try again.'
  }
})

onBeforeUnmount(() => {
  lookup.abort()
  pending.value?.abort()
})

function cancel() {
  pending.value?.abort()
  emit('close')
}

async function download() {
  if (pending.value || !folder.value) return
  const controller = new AbortController()
  pending.value = controller
  error.value = ''
  rows.value = 0
  const { table, filters, sort } = props
  const request = {
    tableId: table.id, revision: table.revision, scope: scope.value,
    delimiter: delimiter.value, rawText: !protect.value,
    ...(scope.value === Scope.CURRENT_VIEW && {
      sort, ...(filters.kind === 'group' ? { filterGroup: filters.group } : { filters: filters.filters }),
    }),
  }
  try {
    const count = await saveCsv(csvFilename(table.name),
      () => tableClient.exportTableRows(request, { signal: controller.signal }),
      controller.signal, n => { rows.value = n })
    toast.success(`Exported ${count} ${count === 1 ? 'row' : 'rows'} from ${table.name}`)
    emit('close')
  } catch (failure) {
    if (controller.signal.aborted || (failure instanceof DOMException && failure.name === 'AbortError')) return
    if (failure instanceof DOMException) {
      error.value = 'Could not save the export. Check disk space and choose a writable location.'
    } else if (failure instanceof ConnectError && failure.code === Code.PermissionDenied) {
      error.value = 'You need read access to export this table. Ask an administrator to check your access.'
    } else if (failure instanceof ConnectError && ![Code.FailedPrecondition, Code.DeadlineExceeded].includes(failure.code)) {
      error.value = `${failure.rawMessage} Refresh the table and check the view before retrying.`
    } else error.value = errorMessage(failure)
  } finally {
    controller.abort()
    pending.value = undefined
  }
}
</script>

<template>
  <Dialog
    :open="true"
    @update:open="open => { if (!open) cancel() }"
  >
    <DialogContent class="max-h-[90dvh] overflow-y-auto sm:max-w-md">
      <DialogHeader>
        <DialogTitle>Export CSV</DialogTitle>
        <DialogDescription class="break-words">
          {{ folder || (error ? 'Folder unavailable' : 'Loading folder…') }} › {{ table.name }}
        </DialogDescription>
      </DialogHeader>
      <fieldset
        class="min-w-0 space-y-4 text-sm"
        :disabled="!!pending"
      >
        <legend class="sr-only">
          Rows to export
        </legend>
        <label class="flex items-start gap-2">
          <input
            v-model="scope"
            class="mt-1"
            type="radio"
            name="export-scope"
            :value="Scope.CURRENT_VIEW"
          >
          <span>Current view
            <span class="block text-muted-foreground">All matching rows across every page, in the current sort order.</span>
          </span>
        </label>
        <label class="flex items-start gap-2">
          <input
            v-model="scope"
            class="mt-1"
            type="radio"
            name="export-scope"
            :value="Scope.ENTIRE_TABLE"
          >
          <span>Entire table
            <span class="block text-muted-foreground">All rows in the order they were added, ignoring filters.</span>
          </span>
        </label>
        <label class="flex items-center justify-between gap-2 border-t pt-4">
          Delimiter
          <select
            v-model="delimiter"
            class="rounded-md border bg-background p-2"
          >
            <option value=",">Comma</option>
            <option value=";">Semicolon</option>
            <option :value="'\t'">Tab</option>
          </select>
        </label>
        <div>
          <label class="flex items-center gap-2">
            <input
              v-model="protect"
              type="checkbox"
            >
            Protect spreadsheet formulas
          </label>
          <p
            class="mt-1 pl-5 text-muted-foreground"
            aria-live="polite"
          >
            {{ protect ? 'Adds an apostrophe to text that could run as a formula, including phone numbers starting with +.'
              : 'Only use raw text for trusted imports. Opening this CSV in a spreadsheet could run formulas.' }}
          </p>
        </div>
        <p class="text-muted-foreground">
          Includes all columns with their keys as headers. Empty text and unset cells both export as blank.
        </p>
      </fieldset>
      <p
        v-if="error"
        role="alert"
        class="text-sm text-destructive"
      >
        {{ error }}
      </p>
      <DialogFooter>
        <span
          v-if="pending"
          role="status"
          class="mr-auto self-center text-sm tabular-nums"
        >{{ rows }} rows</span>
        <Button
          variant="outline"
          @click="cancel"
        >
          Cancel
        </Button>
        <Button
          :disabled="!!pending || !folder"
          @click="download"
        >
          {{ pending ? 'Exporting…' : 'Download CSV' }}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
