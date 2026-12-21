<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { ArrowDownRight, ArrowLeft, Bookmark, ChevronLeft, ChevronRight, Ellipsis, Filter, Plus, RotateCw, Trash2, X } from '@lucide/vue'
import { DropdownMenuContent, DropdownMenuItem, DropdownMenuPortal, DropdownMenuRoot, DropdownMenuTrigger } from 'reka-ui'
import { computed, nextTick, onBeforeUnmount, ref, shallowRef, useTemplateRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { errorMessage, tableClient } from '@/api/client'
import { notifyError } from '@/lib/errorNotifications'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import { useConfirm } from '@/composables/useConfirm'
import type { EditTableRequest, InternalColumn, InternalRow, InternalRowFilter, InternalTableSchema, InternalTableView } from '@/gen/wormation/v1/table_pb'
import { useAuthStore } from '@/stores/auth'
import { type GridFilters, gridFilterLeaves, noGridFilters, sameGridFilters, viewFilters } from '@/tables/gridFilters'
import SaveTableViewDialog from '@/tables/SaveTableViewDialog.vue'
import TableFiltersDialog from '@/tables/TableFiltersDialog.vue'
import TableCellValue from '@/tables/TableCellValue.vue'
import TableContactAction from '@/tables/TableContactAction.vue'
import { InternalIndexMode as Mode } from '@/gen/wormation/v1/table_pb'
import TableGridCellEditor from '@/tables/TableGridCellEditor.vue'
import TableIcon from '@/tables/TableIcon.vue'
import TableImportDialog from '@/tables/TableImportDialog.vue'
import TableQuickFilter from '@/tables/TableQuickFilter.vue'
import TableRowDialog from '@/tables/TableRowDialog.vue'
import TableSchemaDialog from '@/tables/TableSchemaDialog.vue'
import { collectionEntries, columnKindLabel, controlValue, indexHint, isCollection, isNumeric, Kind, selectOptions } from '@/tables/values'

const props = defineProps<{ id: string }>()
const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const confirm = useConfirm()
type SchemaAction = { kind: 'add' } | { kind: 'table' } | { kind: 'column'; column: InternalColumn }
type CellAddress = { row: string; column: string }
type CellDestination = CellAddress | 'before' | 'after' | 'new'
const schemaAction = ref<SchemaAction>()
const importing = ref(false)
const rowDetail = ref<InternalRow>()
const activeCell = shallowRef<CellAddress>()
const selectedCell = shallowRef<CellAddress>()
const newRowId = ref('')
const rowCreation = shallowRef<AbortController>()
const cellEditors = useTemplateRef<InstanceType<typeof TableGridCellEditor>[]>('cellEditors')
const newRowButton = useTemplateRef<HTMLButtonElement>('newRowButton')
const sheet = useTemplateRef<HTMLElement>('sheet')
const sheetStart = useTemplateRef<HTMLElement>('sheetStart')
const sheetEnd = useTemplateRef<HTMLElement>('sheetEnd')
let refreshAfterEdit = false
onBeforeUnmount(() => {
  rowCreation.value?.abort()
  closeFilterDraft()
})
const schema = ref<InternalTableSchema>()
const editableColumns = computed(() => schema.value?.columns.filter((column) => column.spec) ?? [])
const filters = shallowRef<GridFilters>(noGridFilters)
const activeFilters = computed(() => gridFilterLeaves(filters.value))
const quickFilters = computed(() => filters.value.kind === 'flat'
  ? new Map(filters.value.filters.map((filter) => [filter.columnId, filter])) : undefined)
const filterDraft = ref<{ column?: string }>()
const applyingFilters = shallowRef<AbortController>()
let appliedPage: { filters: GridFilters; response: Awaited<ReturnType<typeof fetchRows>> } | undefined
const views = ref<InternalTableView[]>([])
const viewsLoading = ref(true)
const viewsError = ref('')
const viewsRequest = ref(0)
const saveViewFilters = shallowRef<GridFilters>()
const tableId = computed(() => schema.value?.table?.id)
const viewId = computed(() => typeof route.query.view === 'string' && route.query.view !== 'all' ? route.query.view : '')
const selectedView = computed(() => views.value.find((view) => view.id === viewId.value))
const viewError = computed(() => {
  if (!viewId.value) return ''
  if (viewsError.value) return viewsError.value
  if (!selectedView.value) return viewsLoading.value ? '' : 'This saved view is unavailable.'
  return missingFilterColumn(gridFilterLeaves(viewFilters(selectedView.value)))
    ? 'A column used by this view was deleted. Choose another view to see rows.'
    : ''
})
const viewOptions = computed(() => [
  { value: 'all', label: 'All rows' },
  ...views.value.map((view) => ({ value: view.id, label: view.name })),
])
const viewModified = computed(() => {
  const view = selectedView.value
  return view && !sameGridFilters(viewFilters(view), filters.value)
})
const pages = ref([{ cursor: '', offset: 0 }])
const size = ref('50')
const sizeOptions = ['25', '50', '100'].map((value) => ({ value, label: `${value} rows` }))
const currentPage = computed(() => pages.value.at(-1))
const cursor = computed(() => currentPage.value?.cursor ?? '')
const rowOffset = computed(() => currentPage.value?.offset ?? 0)
const rows = ref<InternalRow[]>([])
const changingIndex = ref(false)
const gridLocked = computed(() => changingIndex.value || !!activeCell.value || !!rowCreation.value || !!applyingFilters.value)
const markedCell = computed(() => activeCell.value ?? selectedCell.value)
const tabStop = computed(() => rows.value.some((row) => row.id === selectedCell.value?.row)
  && editableColumns.value.some((column) => column.id === selectedCell.value?.column)
  ? selectedCell.value
  : { row: rows.value[0]?.id, column: editableColumns.value[0]?.id })
const next = ref('')
const loadingSchema = ref(false)
const loadingRows = ref(false)
const schemaError = ref('')
const rowsError = ref('')
const staleCursor = ref(false)
const deleting = ref(false)
const changed = ref(0)
const reloadSchema = ref(0)

watch([() => props.id, () => auth.user?.tenantId, reloadSchema], async ([id, tenant], previous, onCleanup) => {
  const abort = new AbortController()
  onCleanup(() => abort.abort())
  schema.value = undefined
  importing.value = false
  schemaAction.value = undefined
  rowDetail.value = undefined
  resetEditing()
  closeFilterDraft()
  saveViewFilters.value = undefined
  if (previous?.[0] !== id || previous?.[1] !== tenant) {
    views.value = []
    viewsLoading.value = true
    viewsError.value = ''
    filters.value = noGridFilters
  }
  rows.value = []
  next.value = ''
  loadingRows.value = false
  pages.value = [{ cursor: '', offset: 0 }]
  loadingSchema.value = true
  schemaError.value = ''
  try {
    const response = await tableClient.getTable({ tableId: id }, { signal: abort.signal })
    if (!abort.signal.aborted) schema.value = response.schema
  } catch (failure) {
    if (!abort.signal.aborted) schemaError.value = errorMessage(failure)
  } finally {
    if (!abort.signal.aborted) loadingSchema.value = false
  }
}, { immediate: true })

watch([tableId, () => auth.user?.tenantId, viewsRequest], async ([id], _, onCleanup) => {
  if (!id) return
  const abort = new AbortController()
  onCleanup(() => abort.abort())
  viewsLoading.value = true
  viewsError.value = ''
  try {
    const options = { signal: abort.signal }
    const request = { tableId: id }
    const response = await tableClient.listFilterViews(request, options).catch((failure: unknown) => {
      if (ConnectError.from(failure).code !== Code.Unimplemented) throw failure
      return tableClient.listViews(request, options)
    })
    if (!abort.signal.aborted) views.value = response.views
  } catch (failure) {
    if (!abort.signal.aborted) viewsError.value = errorMessage(failure)
  } finally {
    if (!abort.signal.aborted) viewsLoading.value = false
  }
})

function resetViewFilters() {
  filters.value = selectedView.value ? viewFilters(selectedView.value) : noGridFilters
}

watch([viewId, () => selectedView.value?.id], () => {
  closeFilterDraft()
  rows.value = []
  next.value = ''
  resetEditing()
  resetViewFilters()
})

watch([filters, size], () => { pages.value = [{ cursor: '', offset: 0 }] }, { flush: 'sync' })

function missingFilterColumn(leaves: InternalRowFilter[]) {
  const columns = new Set(schema.value?.columns.map((column) => column.id))
  return leaves.some((filter) => !columns.has(filter.columnId))
}

function closeFilterDraft() {
  filterDraft.value = undefined
  applyingFilters.value?.abort()
}

function fetchRows(tableId: string, limit: number, cursor: string, filters: GridFilters, signal: AbortSignal) {
  const request = { tableId, limit, cursor }
  return filters.kind === 'group'
    ? tableClient.listRowsWithFilterGroup({ ...request, filterGroup: filters.group }, { signal })
    : tableClient.listRows({ ...request, filters: filters.filters }, { signal })
}

function resetEditing() {
  activeCell.value = undefined
  selectedCell.value = undefined
  rowCreation.value?.abort()
  rowCreation.value = undefined
  newRowId.value = ''
  refreshAfterEdit = false
}

function previousPage() {
  pages.value = pages.value.slice(0, -1)
}

function nextPage() {
  pages.value = [...pages.value, { cursor: next.value, offset: rowOffset.value + rows.value.length }]
}

watch([schema, cursor, filters, size, changed, viewError, viewId], async (_, __, onCleanup) => {
  const abort = new AbortController()
  onCleanup(() => abort.abort())
  const table = schema.value?.table
  if (!table || table.id !== props.id) return
  if (viewError.value || (viewId.value && !selectedView.value)) {
    loadingRows.value = false
    return
  }
  if (missingFilterColumn(activeFilters.value)) {
    loadingRows.value = false
    rowsError.value = 'A column used by these filters was deleted. Edit or clear the filters to see rows.'
    return
  }
  loadingRows.value = true
  rowsError.value = ''
  staleCursor.value = false
  try {
    const staged = appliedPage
    appliedPage = undefined
    const response = staged?.filters === filters.value
      ? staged.response
      : await fetchRows(table.id, Number(size.value), cursor.value, filters.value, abort.signal)
    if (abort.signal.aborted) return
    if (response.rows.length === 0 && pages.value.length > 1) {
      previousPage()
      return
    }
    rows.value = response.rows
    next.value = response.nextCursor
    if (activeCell.value && !rows.value.some((row) => row.id === activeCell.value?.row)) {
      resetEditing()
    }
  } catch (failure) {
    if (abort.signal.aborted) return
    const code = ConnectError.from(failure).code
    if (code === Code.NotFound) {
      schema.value = undefined
      schemaError.value = 'This table is unavailable.'
    } else {
      staleCursor.value = code === Code.FailedPrecondition && !!cursor.value
      rowsError.value = errorMessage(failure)
    }
  } finally {
    if (!abort.signal.aborted) loadingRows.value = false
  }
})

watch([() => route.query.row, schema], async ([row, current], _, onCleanup) => {
  if (typeof row !== 'string' || !row || !current?.table) return
  const abort = new AbortController()
  onCleanup(() => abort.abort())
  try {
    const response = await tableClient.getRow({ tableId: current.table.id, rowId: row }, { signal: abort.signal })
    if (!abort.signal.aborted && response.row) rowDetail.value = response.row
  } catch (failure) {
    if (!abort.signal.aborted) notifyError('Could not load the table row', { error: failure })
  }
})

async function applyGridFilters(candidate: GridFilters, draftSignal?: AbortSignal): Promise<boolean> {
  const currentSchema = schema.value
  const table = currentSchema?.table
  if (!table || gridLocked.value || viewError.value) return false
  const currentView = viewId.value
  const currentTenant = auth.user?.tenantId
  const currentSize = size.value
  const currentFilters = filters.value
  const abort = new AbortController()
  applyingFilters.value = abort
  const signal = draftSignal ? AbortSignal.any([draftSignal, abort.signal]) : abort.signal
  try {
    const response = await fetchRows(table.id, Number(currentSize), '', candidate, signal)
    if (signal.aborted || currentSchema !== schema.value || currentView !== viewId.value
      || currentTenant !== auth.user?.tenantId
      || currentSize !== size.value || currentFilters !== filters.value || viewError.value) return false
    const applied = { ...candidate }
    appliedPage = { filters: applied, response }
    filters.value = applied
    return true
  } catch (failure) {
    if (signal.aborted) return false
    throw failure
  } finally {
    if (applyingFilters.value === abort) applyingFilters.value = undefined
  }
}

async function applyFilter(id: string, filter: InternalRowFilter | undefined) {
  if (filters.value.kind !== 'flat') return
  const next = filters.value.filters.filter(({ columnId }) => columnId !== id)
  if (filter) next.push(filter)
  try {
    await applyGridFilters({ kind: 'flat', filters: next })
  } catch (error) {
    notifyError('Could not apply the filter', { error })
  }
}

function refresh() {
  changed.value++
  viewsRequest.value++
}

async function chooseView(id?: string) {
  await router.push({ query: { ...route.query, view: id === 'all' ? undefined : id } })
}

async function viewSaved(view: InternalTableView) {
  saveViewFilters.value = undefined
  views.value = [...views.value, view].sort((a, b) => a.name.localeCompare(b.name))
  await chooseView(view.id)
  viewsRequest.value++
}

async function removeView(view: InternalTableView) {
  const table = tableId.value
  const tenant = auth.user?.tenantId
  if (!table || !await confirm({
    title: 'Delete view',
    message: `Delete “${view.name}”? The table and its rows will still be available.`,
    confirmLabel: 'Delete view',
    destructive: true,
  }) || table !== tableId.value || tenant !== auth.user?.tenantId) return
  try {
    await tableClient.editView({ tableId: table, change: { case: 'deleteViewId', value: view.id } })
    if (table !== tableId.value || tenant !== auth.user?.tenantId) return
    views.value = views.value.filter((saved) => saved.id !== view.id)
    if (viewId.value === view.id) await chooseView()
  } catch (failure) {
    notifyError('Could not delete the table view', { error: failure })
  } finally {
    if (table === tableId.value && tenant === auth.user?.tenantId) viewsRequest.value++
  }
}

const canEditCell = computed(() => !loadingRows.value && !deleting.value && !rowCreation.value && !applyingFilters.value)

function cellValue(row: InternalRow, column: InternalColumn) {
  const encoded = row.valuesJson[column.id]
  if (column.spec?.settings?.presentation.case === 'checkbox') {
    return encoded === undefined ? 'Empty' : encoded === 'true' ? 'Checked' : 'Unchecked'
  }
  if (encoded === undefined) return '—'
  if (column.spec && isCollection(column.spec.kind)) return collectionEntries(column.spec, encoded).map(entry => entry.label).join(', ') || 'No selections'
  if (column.spec?.kind === Kind.BOOLEAN) return encoded === 'true' ? 'Yes' : 'No'
  const raw = row.linkLabels[column.id] || controlValue(encoded, column.spec?.kind ?? Kind.UNSPECIFIED)
  if (column.spec?.kind !== Kind.SINGLE_SELECT) return raw
  const option = selectOptions(column.spec).find(({ key }) => key === raw)
  return option ? `${option.label}${option.archived ? ' (Archived)' : ''}` : raw
}

function startCell(row: InternalRow, column: InternalColumn) {
  if (!canEditCell.value) return
  const destination = { row: row.id, column: column.id }
  if (activeCell.value) {
    if (!isEditing(row, column)) void commitCell(destination)
  } else {
    selectedCell.value = destination
    activeCell.value = destination
  }
}

function isEditing(row: InternalRow, column: InternalColumn) {
  return activeCell.value?.row === row.id && activeCell.value.column === column.id
}

async function clearSelectedCell(row: InternalRow, column: InternalColumn) {
  if (activeCell.value || !canEditCell.value || row.valuesJson[column.id] === undefined) return
  startCell(row, column)
  await nextTick()
  await commitCell(undefined, true)
}

function focusCell(cell: CellAddress, preventScroll = true) {
  sheet.value?.querySelector<HTMLButtonElement>(
    `[data-cell-row="${CSS.escape(cell.row)}"][data-cell-column="${CSS.escape(cell.column)}"]`,
  )?.focus({ preventScroll })
}

async function selectWithArrow(event: KeyboardEvent, rowIndex: number, column: InternalColumn) {
  if (!event.key.startsWith('Arrow') || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey
    || activeCell.value || !canEditCell.value) return
  event.preventDefault()
  const columnIndex = editableColumns.value.findIndex(({ id }) => id === column.id)
  const row = rows.value[rowIndex + (event.key === 'ArrowDown' ? 1 : event.key === 'ArrowUp' ? -1 : 0)]
  const neighbor = editableColumns.value[columnIndex + (event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0)]
  if (!row || !neighbor) return
  const destination = { row: row.id, column: neighbor.id }
  selectedCell.value = destination
  await nextTick()
  focusCell(destination, false)
}

function refreshEditedRows() {
  if (!refreshAfterEdit) return
  refreshAfterEdit = false
  newRowId.value = ''
  changed.value++
}

async function closeCell(boundary?: 'before' | 'after') {
  const cell = activeCell.value
  activeCell.value = undefined
  refreshEditedRows()
  await nextTick()
  if (boundary) {
    const boundaryTarget = boundary === 'before' ? sheetStart.value : newRowButton.value ?? sheetEnd.value
    boundaryTarget?.focus({ preventScroll: true })
  } else if (cell) {
    focusCell(cell)
  }
}

function replaceRow(row: InternalRow) {
  rows.value = rows.value.map((current) => current.id === row.id ? row : current)
}

async function reloadCell(row: InternalRow) {
  replaceRow(row)
  refreshAfterEdit ||= activeFilters.value.length > 0
  await closeCell()
}

async function commitCell(destination?: CellDestination, clear = false) {
  const cell = activeCell.value
  const editor = cellEditors.value?.[0]
  if (!cell || !editor || rowCreation.value) return
  const result = await editor.commit(clear)
  if (activeCell.value !== cell || result.status === 'blocked') return
  if (result.status === 'saved') {
    replaceRow(result.row)
    refreshAfterEdit ||= activeFilters.value.length > 0
  }
  if (destination === 'new') {
    activeCell.value = undefined
    await addSheetRow()
  } else if (destination && typeof destination === 'object') {
    selectedCell.value = destination
    activeCell.value = destination
  } else {
    await closeCell(destination)
  }
}

function stepCell(direction: -1 | 1) {
  const cell = activeCell.value
  const columns = editableColumns.value
  if (!cell || !columns.length) return
  const rowIndex = rows.value.findIndex((row) => row.id === cell.row)
  const columnIndex = columns.findIndex((column) => column.id === cell.column)
  if (rowIndex < 0 || columnIndex < 0) return
  const index = rowIndex * columns.length + columnIndex + direction
  const row = rows.value[Math.floor(index / columns.length)]
  const column = columns[index % columns.length]
  void commitCell(row && column ? { row: row.id, column: column.id } : direction > 0 ? 'after' : 'before')
}

function newSheetRow() {
  if (activeCell.value) void commitCell('new')
  else void addSheetRow()
}

async function addSheetRow() {
  const table = tableId.value
  if (!table || !canEditCell.value) return
  const abort = new AbortController()
  rowCreation.value = abort
  try {
    const { row } = await tableClient.editRow({
      tableId: table, change: { case: 'create', value: {} },
    }, { signal: abort.signal })
    if (!row || abort.signal.aborted) return
    const column = editableColumns.value[0]
    refreshAfterEdit = true
    // Keep an otherwise-filtered draft row visible until the user finishes editing it.
    rows.value = [...rows.value, row]
    newRowId.value = row.id
    if (column) {
      const cell = { row: row.id, column: column.id }
      selectedCell.value = cell
      activeCell.value = cell
    } else refreshEditedRows()
  } catch (failure) {
    if (abort.signal.aborted) return
    notifyError('Could not add the row', { error: failure })
    refreshEditedRows()
  } finally {
    if (rowCreation.value === abort) rowCreation.value = undefined
  }
}

function updateSchema(saved: InternalTableSchema) {
  if (saved.table?.id !== props.id) return
  schemaAction.value = undefined
  const ids = new Set(saved.columns.map((column) => column.id))
  if (activeCell.value && !ids.has(activeCell.value.column)) activeCell.value = undefined
  closeFilterDraft()
  schema.value = saved
}

const indexModes = [
  { value: Mode.NONE, label: 'None' },
  { value: Mode.STANDARD, label: 'Standard' },
  { value: Mode.UNIQUE, label: 'Unique' },
]

function hasContactAction(column: InternalColumn) {
  return [Kind.URL, Kind.EMAIL, Kind.PHONE].includes(column.spec?.kind ?? Kind.UNSPECIFIED)
}

async function setIndex(column: InternalColumn, mode: Mode) {
  const table = schema.value?.table
  if (!table || changingIndex.value || mode === column.indexMode) return
  changingIndex.value = true
  try {
    if (mode === Mode.UNIQUE || column.indexMode === Mode.UNIQUE) {
      const enabling = mode === Mode.UNIQUE
      if (!await confirm({
        title: enabling ? 'Require unique values?' : 'Allow duplicates?',
        message: `“${column.spec?.name}”: ${enabling ? 'Existing duplicates prevent this change. Future duplicate writes will fail. Empty cells may repeat.' : 'Duplicate values will be allowed again.'} All rows remain. ${indexHint(column.spec?.kind)}`,
        confirmLabel: enabling ? 'Require unique values' : 'Allow duplicates',
      })) return
    }
    if (table.id !== props.id) return
    const { schema: saved } = await tableClient.editTable({
      tableId: table.id, revision: table.revision,
      change: { case: 'setColumnIndex', value: { columnId: column.id, mode } },
    })
    if (table.id !== props.id) return
    pages.value = [{ cursor: '', offset: 0 }]
    if (saved) updateSchema(saved)
    else reloadSchema.value++
  } catch (error) {
    if (table.id === props.id) {
      notifyError('Could not change the column index', { error })
      reloadSchema.value++
    }
  } finally {
    changingIndex.value = false
  }
}

async function removeSchema(column?: InternalColumn) {
  const table = schema.value?.table
  if (!table) return
  const accepted = await confirm({
    title: column ? 'Delete column' : 'Delete table',
    message: column
      ? `Delete “${column.spec?.name}” and its values in every row? Flows using this column will need updating.`
      : `Delete “${table.name}”, all its rows and columns? Flows using this table will need updating.`,
    confirmLabel: 'Delete',
    destructive: true,
  })
  if (!accepted || table.id !== props.id) return
  const change: EditTableRequest['change'] = column ? { case: 'deleteColumnId', value: column.id } : { case: 'deleteTable', value: true }
  try {
    const response = await tableClient.editTable({ tableId: table.id, revision: table.revision, change })
    if (response.schema) updateSchema(response.schema)
    else if (table.id === props.id) {
      schema.value = undefined
      schemaError.value = 'This table is unavailable.'
    }
  } catch (failure) {
    notifyError(column ? 'Could not delete the column' : 'Could not delete the table', { error: failure })
  }
}

async function removeRow(row: InternalRow) {
  const table = props.id
  const accepted = await confirm({
    title: 'Delete row',
    message: 'Delete this row and all of its cell values?',
    confirmLabel: 'Delete',
    destructive: true,
  })
  if (!accepted || props.id !== table) return
  deleting.value = true
  try {
    await tableClient.editRow({
      tableId: table, rowId: row.id, revision: row.revision, change: { case: 'delete', value: true },
    })
    changed.value++
  } catch (failure) {
    notifyError('Could not delete the row', { error: failure })
    if (ConnectError.from(failure).code === Code.FailedPrecondition) {
      rowsError.value = 'The row could not be deleted. Refresh to see the current rows and links.'
    }
  } finally {
    deleting.value = false
  }
}
</script>

<template>
  <section class="flex h-full min-w-0 flex-col gap-3 p-3 sm:p-5">
    <RouterLink
      :to="{ name: 'tables' }"
      class="inline-flex w-fit items-center gap-1.5 text-xs font-medium text-muted-foreground hover:text-foreground hover:underline"
    >
      <ArrowLeft class="size-4" /> Tables
    </RouterLink>
    <p
      v-if="loadingSchema"
      class="text-sm text-muted-foreground"
    >
      Loading table…
    </p>
    <div
      v-else-if="schemaError"
      role="alert"
      class="space-y-2"
    >
      <h1 class="text-2xl font-semibold">
        Table unavailable
      </h1>
      <p class="text-sm text-destructive">
        {{ schemaError }}
      </p>
      <Button
        variant="outline"
        @click="reloadSchema++"
      >
        Reload
      </Button>
    </div>
    <template v-else-if="schema?.table">
      <header class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex min-w-0 items-center gap-3">
          <div class="flex size-9 shrink-0 items-center justify-center rounded-md bg-primary/10 text-primary-text">
            <TableIcon
              :icon="schema.table.icon"
              class="size-4.5"
            />
          </div>
          <h1 class="min-w-0 break-words text-xl font-semibold tracking-tight sm:text-2xl">
            {{ schema.table.name }}
          </h1>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <Button
            v-if="auth.editor"
            size="sm"
            :disabled="!canEditCell || !!viewError || !!rowsError || !!(viewId && !selectedView)"
            @mousedown="activeCell && $event.preventDefault()"
            @click="newSheetRow"
          >
            <Plus /> Add row
          </Button>
          <Button
            v-if="auth.editor"
            size="sm"
            variant="outline"
            :disabled="gridLocked || !schema.columns.length || !!activeCell"
            @click="importing = true"
          >
            Import CSV
          </Button>
          <TableImportDialog
            v-if="importing && auth.editor"
            :key="`${schema.table.id}:${schema.table.revision}`"
            :table="schema.table"
            :columns="schema.columns"
            @close="importing = false"
            @imported="refresh"
          />
          <DropdownMenuRoot v-if="auth.administrator">
            <DropdownMenuTrigger as-child>
              <Button
                variant="outline"
                size="icon-sm"
                aria-label="Table actions"
                :disabled="gridLocked"
              >
                <Ellipsis />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuPortal>
              <DropdownMenuContent
                align="end"
                class="z-50 min-w-32 rounded-md border bg-popover p-1 text-popover-foreground shadow-md"
              >
                <DropdownMenuItem
                  class="cursor-default rounded-sm px-2 py-1.5 text-sm outline-none data-highlighted:bg-muted"
                  @select="schemaAction = { kind: 'table' }"
                >
                  Edit table
                </DropdownMenuItem>
                <DropdownMenuItem
                  class="cursor-default rounded-sm px-2 py-1.5 text-sm outline-none data-highlighted:bg-muted"
                  @select="removeSchema()"
                >
                  Delete table
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenuPortal>
          </DropdownMenuRoot>
        </div>
      </header>
      <div
        ref="sheetStart"
        tabindex="-1"
        class="flex flex-wrap items-center justify-between gap-2 rounded-md border bg-muted/40 p-1.5"
      >
        <div class="flex flex-wrap items-center gap-2">
          <SimpleSelect
            :model-value="viewId ? selectedView?.id : 'all'"
            :options="viewOptions"
            :placeholder="viewsLoading ? 'Loading view…' : 'Unavailable view'"
            :disabled="gridLocked"
            class="w-auto min-w-32 max-w-56 bg-background"
            aria-label="Table view"
            @update:model-value="chooseView"
          />
          <Button
            variant="outline"
            size="sm"
            :disabled="gridLocked || !!viewError || !!(viewId && !selectedView)"
            @click="filterDraft = {}"
          >
            <Filter /> Filters
          </Button>
          <span
            v-if="activeFilters.length && !viewError"
            class="inline-flex items-center gap-1 rounded-sm bg-primary/10 px-2 py-1 text-xs font-medium text-primary-text"
          >
            <Filter
              class="size-3"
              aria-hidden="true"
            />
            {{ activeFilters.length }} {{ activeFilters.length === 1 ? 'filter' : 'filters' }}
          </span>
          <Button
            v-if="activeFilters.length && !viewError"
            variant="ghost"
            size="sm"
            :disabled="gridLocked"
            @click="filters = noGridFilters"
          >
            <X /> Clear filters
          </Button>
          <Button
            v-if="viewModified && !viewError"
            variant="ghost"
            size="sm"
            :disabled="gridLocked"
            @click="resetViewFilters"
          >
            Reset to saved filters
          </Button>
          <Button
            v-if="auth.editor && activeFilters.length && !viewError && !rowsError && (!selectedView || viewModified)"
            variant="outline"
            size="sm"
            :disabled="gridLocked"
            @click="saveViewFilters = filters"
          >
            <Bookmark /> Save as view
          </Button>
          <Button
            v-if="auth.editor && selectedView"
            variant="ghost"
            size="sm"
            :disabled="gridLocked"
            @click="removeView(selectedView)"
          >
            Delete view
          </Button>
        </div>
        <div class="flex items-center gap-2">
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label="Refresh table"
            title="Refresh table"
            :disabled="gridLocked"
            @click="refresh"
          >
            <RotateCw />
          </Button>
        </div>
      </div>
      <p
        v-if="viewsError && !viewId"
        role="alert"
        class="text-sm text-destructive"
      >
        Could not load saved views: {{ viewsError }}
      </p>
      <div class="table-sheet flex min-h-40 flex-1 flex-col overflow-hidden rounded-lg border bg-background">
        <div
          ref="sheet"
          class="sheet-viewport min-h-0 flex-1 overflow-auto"
          role="region"
          :aria-label="`${schema.table.name} sheet`"
          :aria-busy="loadingRows"
        >
          <table
            class="table-fixed border-separate border-spacing-0 text-sm"
            :style="{ width: `max(100%, ${3 + schema.columns.length * 12.5 + (auth.editor ? 3 : 0)}rem)` }"
          >
            <colgroup>
              <col class="w-12">
              <col
                v-for="column in schema.columns"
                :key="column.id"
              >
              <col v-if="!schema.columns.length">
              <col
                v-if="auth.editor"
                class="w-12"
              >
            </colgroup>
            <TableHeader class="sticky top-0 z-30 shadow-[0_1px_0_var(--sheet-header-divider)]">
              <TableRow class="hover:bg-transparent">
                <TableHead
                  scope="col"
                  class="sheet-gutter sticky left-0 z-10 h-12 border-e px-0 text-center text-xs text-muted-foreground"
                >
                  <span aria-hidden="true">#</span>
                  <span class="sr-only">Row</span>
                </TableHead>
                <TableHead
                  v-for="column in schema.columns"
                  :key="column.id"
                  scope="col"
                  class="sheet-heading h-12 border-e px-2.5"
                  :class="{ 'sheet-heading-active': markedCell?.column === column.id }"
                >
                  <div class="flex items-center justify-between gap-1">
                    <div class="min-w-0">
                      <div
                        class="truncate text-[0.8125rem] font-semibold text-foreground"
                        :title="column.spec?.name"
                      >
                        {{ column.spec?.name }}
                      </div>
                      <div class="truncate text-[0.6875rem] leading-4 text-muted-foreground">
                        {{ columnKindLabel(column.spec) }}
                        <span v-if="column.indexMode === Mode.UNIQUE"> · Unique</span>
                        <span v-else-if="column.indexMode === Mode.STANDARD"> · Standard</span>
                      </div>
                    </div>
                    <div class="flex shrink-0 items-center gap-px">
                      <TableQuickFilter
                        v-if="quickFilters && !viewError && (!viewId || selectedView)"
                        :column="column"
                        :active="quickFilters.get(column.id)"
                        :disabled="gridLocked"
                        @apply="applyFilter(column.id, $event)"
                      />
                      <Button
                        v-else-if="!viewError && (!viewId || selectedView)"
                        variant="ghost"
                        size="icon"
                        class="size-7"
                        :class="activeFilters.some(({ columnId }) => columnId === column.id)
                          ? 'bg-primary/15 text-primary-text' : 'text-muted-foreground'"
                        :disabled="gridLocked"
                        :aria-label="`Filter ${column.spec?.name ?? column.key}`"
                        @click="filterDraft = { column: column.id }"
                      >
                        <Filter aria-hidden="true" />
                      </Button>
                      <DropdownMenuRoot v-if="auth.administrator && column.spec">
                        <DropdownMenuTrigger as-child>
                          <Button
                            size="icon"
                            variant="ghost"
                            class="size-7 text-muted-foreground"
                            :disabled="gridLocked"
                            :aria-label="`Actions for ${column.spec.name}`"
                          >
                            <Ellipsis />
                          </Button>
                        </DropdownMenuTrigger>
                        <DropdownMenuPortal>
                          <DropdownMenuContent
                            align="start"
                            class="z-50 min-w-32 rounded-md border bg-popover p-1 text-popover-foreground shadow-md"
                          >
                            <DropdownMenuItem
                              class="cursor-default rounded-sm px-2 py-1.5 text-sm outline-none data-highlighted:bg-muted"
                              @select="schemaAction = { kind: 'column', column }"
                            >
                              Edit column
                            </DropdownMenuItem>
                            <div class="my-1 max-w-64 border-y px-2 py-2 text-xs leading-4 text-muted-foreground">
                              <strong class="text-foreground">Column index</strong>
                              <p>{{ indexHint(column.spec.kind) }}</p>
                              <template v-if="![Kind.JSON, Kind.LINK].includes(column.spec.kind)">
                                <p class="my-1">
                                  Building blocks writes. Indexes use storage and slow writes. Up to eight per table.
                                </p>
                                <DropdownMenuItem
                                  v-for="mode in indexModes"
                                  :key="mode.value"
                                  class="cursor-default rounded-sm py-1.5 ps-2 text-sm text-foreground outline-none data-highlighted:bg-muted data-disabled:opacity-60"
                                  :disabled="changingIndex || mode.value === column.indexMode || (mode.value === Mode.UNIQUE && isCollection(column.spec.kind))"
                                  @select="setIndex(column, mode.value)"
                                >
                                  {{ mode.label }} {{ mode.value === column.indexMode ? '✓' : '' }}
                                </DropdownMenuItem>
                              </template>
                            </div>
                            <DropdownMenuItem
                              class="cursor-default rounded-sm px-2 py-1.5 text-sm outline-none data-highlighted:bg-muted"
                              @select="removeSchema(column)"
                            >
                              Delete column
                            </DropdownMenuItem>
                          </DropdownMenuContent>
                        </DropdownMenuPortal>
                      </DropdownMenuRoot>
                    </div>
                  </div>
                </TableHead>
                <TableHead
                  v-if="!schema.columns.length"
                  scope="col"
                  class="sheet-heading h-12 border-e px-2.5 text-xs text-muted-foreground"
                >
                  {{ auth.administrator ? 'Use + to add your first column' : 'No columns' }}
                </TableHead>
                <TableHead
                  v-if="auth.editor"
                  scope="col"
                  class="sheet-heading sticky end-0 z-10 h-12 border-s px-0 text-center"
                >
                  <span class="sr-only">Row actions</span>
                  <Button
                    v-if="auth.administrator"
                    size="icon"
                    variant="ghost"
                    class="size-8 text-primary-text"
                    aria-label="Add column"
                    title="Add column"
                    :disabled="gridLocked"
                    @click="schemaAction = { kind: 'add' }"
                  >
                    <Plus />
                  </Button>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody v-if="!rowsError && !viewError">
              <TableRow
                v-for="(row, index) in rows"
                :key="row.id"
                class="sheet-row transition-none"
              >
                <TableHead
                  scope="row"
                  class="sheet-gutter sticky left-0 z-10 h-9 border-e border-b p-0 text-center text-xs tabular-nums text-muted-foreground"
                  :class="{ 'sheet-heading-active': markedCell?.row === row.id }"
                >
                  <button
                    type="button"
                    class="block h-9 w-full hover:text-foreground focus-visible:-outline-offset-2 focus-visible:outline-ring"
                    :aria-label="row.id === newRowId ? 'Open new row details' : `Open row ${rowOffset + index + 1} details`"
                    :title="`Row ID: ${row.id}`"
                    :disabled="gridLocked || loadingRows"
                    @click="rowDetail = row"
                  >
                    {{ row.id === newRowId ? 'New' : rowOffset + index + 1 }}
                  </button>
                </TableHead>
                <TableCell
                  v-for="column in schema.columns"
                  :key="column.id"
                  class="sheet-cell relative h-9 border-e border-b p-0 align-top"
                  :class="{ 'sheet-cell-editing': isEditing(row, column), 'sheet-number': isNumeric(column.spec?.kind) }"
                >
                  <TableGridCellEditor
                    v-if="column.spec && isEditing(row, column)"
                    ref="cellEditors"
                    :table-id="id"
                    :row="row"
                    :column-id="column.id"
                    :spec="column.spec"
                    @close="closeCell()"
                    @save="commitCell(undefined, $event)"
                    @move="stepCell"
                    @reloaded="reloadCell"
                  />
                  <div
                    v-else
                    class="relative h-9"
                  >
                    <button
                      v-if="auth.editor && column.spec"
                      type="button"
                      class="sheet-trigger block size-full cursor-cell truncate px-2.5 text-start"
                      :class="{ 'pe-9': (column.spec.targetTable || hasContactAction(column)) && row.valuesJson[column.id], 'text-muted-foreground/65': row.valuesJson[column.id] === undefined }"
                      :data-cell-row="row.id"
                      :data-cell-column="column.id"
                      :tabindex="tabStop?.row === row.id && tabStop.column === column.id ? 0 : -1"
                      :aria-label="`Edit ${column.spec.name}`"
                      :aria-description="cellValue(row, column)"
                      :aria-disabled="!canEditCell"
                      @mousedown="activeCell && $event.preventDefault()"
                      @focus="!activeCell && (selectedCell = { row: row.id, column: column.id })"
                      @click="startCell(row, column)"
                      @keydown="selectWithArrow($event, index, column)"
                      @keydown.f2.prevent="startCell(row, column)"
                      @keydown.delete.prevent="clearSelectedCell(row, column)"
                    >
                      <TableCellValue
                        :spec="column.spec"
                        :encoded="row.valuesJson[column.id]"
                        :text="cellValue(row, column)"
                      />
                    </button>
                    <RouterLink
                      v-if="column.spec?.targetTable && row.valuesJson[column.id] && !gridLocked"
                      :class="auth.editor ? 'absolute end-1 top-1 flex size-7 items-center justify-center rounded-sm' : 'block truncate px-2.5 leading-9 underline underline-offset-2'"
                      class="text-primary-text hover:bg-primary/10"
                      :aria-label="cellValue(row, column)"
                      :title="`Open linked row: ${cellValue(row, column)}`"
                      :to="{ name: 'internal-table', params: { id: column.spec.targetTable }, query: { row: controlValue(row.valuesJson[column.id], Kind.LINK) } }"
                    >
                      <ArrowDownRight
                        v-if="auth.editor"
                        class="size-3.5"
                        aria-hidden="true"
                      />
                      <template v-else>
                        {{ cellValue(row, column) }}
                      </template>
                    </RouterLink>
                    <span
                      v-else-if="!auth.editor"
                      class="block truncate px-2.5 leading-9"
                      :class="{ 'pe-9': hasContactAction(column) }"
                    >
                      <TableCellValue
                        :spec="column.spec"
                        :encoded="row.valuesJson[column.id]"
                        :text="cellValue(row, column)"
                      />
                    </span>
                    <TableContactAction
                      v-if="hasContactAction(column) && !gridLocked && row.valuesJson[column.id]"
                      :kind="column.spec?.kind"
                      :text="cellValue(row, column)"
                    />
                  </div>
                </TableCell>
                <TableCell
                  v-if="!schema.columns.length"
                  class="border-e border-b"
                />
                <TableCell
                  v-if="auth.editor"
                  class="sheet-actions sticky end-0 z-10 border-s border-b p-0 text-center"
                >
                  <Button
                    variant="ghost"
                    size="icon"
                    class="size-7 text-muted-foreground hover:text-destructive"
                    aria-label="Delete"
                    :title="`Delete row ${rowOffset + index + 1}`"
                    :disabled="gridLocked || loadingRows || deleting"
                    @click="removeRow(row)"
                  >
                    <Trash2 />
                  </Button>
                </TableCell>
              </TableRow>
            </TableBody>
            <tfoot
              v-if="auth.editor && !rowsError && !viewError && (!viewId || selectedView)"
              class="sticky bottom-0 z-20"
            >
              <tr>
                <td
                  :colspan="Math.max(1, schema.columns.length) + 2"
                  class="border-t bg-background"
                >
                  <button
                    ref="newRowButton"
                    type="button"
                    class="sticky start-0 inline-flex h-9 items-center gap-2 px-3 text-xs font-medium text-primary-text hover:bg-primary/10 focus-visible:-outline-offset-2 focus-visible:outline-ring disabled:opacity-50"
                    :disabled="!canEditCell"
                    @mousedown="activeCell && $event.preventDefault()"
                    @click="newSheetRow"
                  >
                    <Plus
                      class="size-4"
                      aria-hidden="true"
                    />
                    {{ rowCreation ? 'Adding row…' : 'New row' }}
                  </button>
                </td>
              </tr>
            </tfoot>
          </table>
          <div
            v-if="rowsError || viewError"
            role="alert"
            class="p-5 text-sm text-destructive"
          >
            {{ viewError || rowsError }}
            <Button
              v-if="!viewError && staleCursor"
              size="sm"
              variant="outline"
              @click="reloadSchema++"
            >
              Restart paging
            </Button>
          </div>
          <p
            v-else-if="(viewId && !selectedView) || (loadingRows && !rows.length)"
            class="p-5 text-sm text-muted-foreground"
          >
            Loading rows…
          </p>
          <p
            v-else-if="!rows.length"
            class="p-5 text-sm text-muted-foreground"
          >
            {{ activeFilters.length ? 'No matching rows.' : 'This table has no rows.' }}
          </p>
        </div>
        <footer
          ref="sheetEnd"
          tabindex="-1"
          class="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 border-t bg-muted/40 px-2.5 py-1.5 text-xs text-muted-foreground sm:px-3"
        >
          <div class="flex items-center gap-3">
            <span class="tabular-nums">{{ rows.length }} {{ rows.length === 1 ? 'row' : 'rows' }} on page {{ pages.length }}</span>
            <span
              v-if="auth.editor && schema.columns.length"
              class="hidden items-center gap-1.5 lg:inline-flex"
            >
              <span aria-hidden="true">↑ ↓ ← →</span> Select
              <kbd class="sheet-key ms-1">Tab</kbd> Next cell
              <kbd class="sheet-key ms-1">Shift+Tab</kbd> Previous cell
              <kbd class="sheet-key ms-1">Esc</kbd> Cancel
            </span>
          </div>
          <div class="flex items-center gap-1">
            <SimpleSelect
              :model-value="size"
              :options="sizeOptions"
              :disabled="gridLocked"
              aria-label="Rows per page"
              class="me-1 w-auto"
              @update:model-value="size = $event ?? '50'"
            />
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label="Previous"
              title="Previous page"
              :disabled="gridLocked || !!viewError || loadingRows || pages.length < 2"
              @click="previousPage"
            >
              <ChevronLeft />
            </Button>
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label="Next"
              title="Next page"
              :disabled="gridLocked || !!viewError || loadingRows || !next"
              @click="nextPage"
            >
              <ChevronRight />
            </Button>
          </div>
        </footer>
      </div>
      <TableFiltersDialog
        v-if="filterDraft"
        :columns="editableColumns"
        :active="filters"
        :column="filterDraft.column"
        :apply="applyGridFilters"
        @close="closeFilterDraft"
      />
      <SaveTableViewDialog
        v-if="saveViewFilters"
        :table-id="id"
        :filters="saveViewFilters"
        @close="saveViewFilters = undefined"
        @saved="viewSaved"
      />
      <TableRowDialog
        v-if="rowDetail"
        :key="rowDetail.id"
        :table="id"
        :row="rowDetail"
        :columns="schema.columns"
        :read-only="!auth.editor"
        @close="rowDetail = undefined"
        @saved="rowDetail = undefined; changed++"
      />
      <TableSchemaDialog
        v-if="schemaAction"
        :table="schema.table"
        :action="schemaAction"
        @close="schemaAction = undefined"
        @saved="updateSchema"
        @reload="reloadSchema++"
      />
    </template>
  </section>
</template>

<style scoped>
.table-sheet {
  --sheet-header: color-mix(in oklab, var(--muted) 83%, var(--primary) 17%);
  --sheet-header-active: color-mix(in oklab, var(--muted) 70%, var(--primary) 30%);
  --sheet-header-divider: color-mix(in oklab, var(--border) 60%, var(--primary) 40%);
  --sheet-gutter: color-mix(in oklab, var(--background) 48%, var(--muted) 52%);
  --sheet-stripe: color-mix(in oklab, var(--background) 72%, var(--muted) 28%);
}

.sheet-viewport {
  scroll-padding-block-start: 3.125rem;
  scroll-padding-block-end: 2.5rem;
  scroll-padding-inline-start: 3rem;
  scroll-padding-inline-end: 3rem;
}

.sheet-heading,
thead .sheet-gutter {
  background: var(--sheet-header);
  border-color: var(--sheet-header-divider);
}

.sheet-row {
  --sheet-row-background: var(--background);
  background: var(--sheet-row-background);
}

.sheet-row:nth-child(even) {
  --sheet-row-background: var(--sheet-stripe);
}

.sheet-actions {
  background: var(--sheet-row-background);
}

.sheet-row .sheet-gutter {
  background: var(--sheet-gutter);
}

.sheet-heading-active,
.sheet-row .sheet-gutter.sheet-heading-active {
  background: var(--sheet-header-active);
  color: var(--foreground);
}

.sheet-trigger:not([aria-disabled='true']):hover {
  background: color-mix(in oklab, var(--primary) 8%, transparent);
}

.sheet-trigger:focus-visible {
  outline: 2px solid var(--ring);
  outline-offset: -2px;
}

.sheet-cell-editing {
  background: color-mix(in oklab, var(--background) 94%, var(--primary) 6%);
}

.sheet-cell-editing::after {
  position: absolute;
  inset: 0;
  border: 2px solid var(--ring);
  content: '';
  pointer-events: none;
}

.sheet-number {
  font-variant-numeric: tabular-nums;
}

.sheet-number .sheet-trigger,
.sheet-number > div > span,
.sheet-number :deep(input) {
  text-align: end;
}

.sheet-key {
  border: 1px solid var(--border);
  border-radius: 0.25rem;
  background: var(--background);
  padding: 0.0625rem 0.25rem;
  font: inherit;
}
</style>
