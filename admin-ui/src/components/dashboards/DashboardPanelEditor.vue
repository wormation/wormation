<script setup lang="ts">
import {
  AlignEndHorizontal,
  AlignStartVertical,
  ArrowDown,
  ArrowUp,
  Braces,
  Check,
  Circle,
  Database,
  Donut,
  GripVertical,
  KeyRound,
  Layers,
  LayoutGrid,
  Loader2,
  Pencil,
  Plus,
  RefreshCw,
  Table2,
  Trash2,
} from '@lucide/vue'
import { computed, defineAsyncComponent, provide, ref, watch } from 'vue'

import { credentialClient, dashboardClient, errorMessage, tableClient } from '@/api/client'
import { chartTypes } from '@/components/dashboards/chartTypes'
import DashboardChart from '@/components/dashboards/DashboardChart.vue'
import DashboardKvSelection from './DashboardKvSelection.vue'
import DashboardStatRules from './DashboardStatRules.vue'
import { expiryDelay, parseKvResult } from '@/lib/dashboardStat'
import DashboardTable from '@/components/dashboards/DashboardTable.vue'
import FilterBuilder from '@/components/FilterBuilder.vue'
import type { FilterCondition, FilterGroup } from '@/components/filterBuilder'
import SimpleSelect, { type Option } from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { PanelQueryStatus } from '@/gen/wormation/v1/dashboard_pb'
import { useConfirm } from '@/composables/useConfirm'
import { InternalColumnKind } from '@/gen/wormation/v1/table_pb'
import {
  applyRowTableItems,
  BUCKET_OPTIONS,
  classifyDbColumnKind,
  clonePanel,
  COMMON_TIME_ZONES,
  discoverJsonPaths,
  HEIGHT_OPTIONS,
  MAX_PANEL_HEIGHT_PX,
  MEASURE_OPS,
  mergedRowTableItems,
  MIN_PANEL_HEIGHT_PX,
  NON_GROUPABLE_KINDS,
  NUMERIC_KINDS,
  TEMPORAL_KINDS,
  WIDTH_OPTIONS,
  type DashboardFilterCondition,
  type DashboardFilterGroup,
  type Dimension,
  type DiscoveredJsonPath,
  type JsonColumnSpec,
  type Measure,
  type MeasureOp,
  type Panel,
  type QueryResult,
  type SortDirection,
  type TimeRange,
} from '@/lib/dashboards'
import { expressionInputPage } from '@/flow/dataMapping'
import {
  DATE_PARTS, datePartExpression, expressionColumns, mapExpressionColumns, refreshExpressionNames, starterExpression,
} from '@/lib/dashboardExpressions'
import { useAuthStore } from '@/stores/auth'
import TablePicker from '@/tables/TablePicker.vue'
import { tableChoices, type TableChoice } from '@/tables/tableChoices'

const ExpressionEditor = defineAsyncComponent(() => import('@/flow/fields/ExpressionEditor.vue'))

const props = defineProps<{
  open: boolean
  panel: Panel
  creating?: boolean
  range: TimeRange
  dashboardTimeZone?: string
}>()

const emit = defineEmits<{
  'update:open': [value: boolean]
  save: [panel: Panel]
}>()

interface SchemaColumn {
  id: string
  name: string
  kind: string
  nativeType?: string
}

const auth = useAuthStore()
const confirm = useConfirm()
const draft = ref<Panel>(clonePanel(props.panel))
const headerChoiceMade = ref(false)
const timeSeries = computed(() => draft.value.chart.kind === 'line' || draft.value.chart.kind === 'area')
const scalar = computed(() => ['stat', 'gauge'].includes(draft.value.chart.kind))
const hierarchy = computed(() => ['tree', 'treemap'].includes(draft.value.chart.kind))
const comparison = computed(() => ['parallel', 'radar'].includes(draft.value.chart.kind))
const minMeasures = computed(() => draft.value.chart.kind === 'radar' ? 3 : draft.value.chart.kind === 'parallel' ? 2 : 1)
const multipleMeasures = computed(() => timeSeries.value || comparison.value || ['bar', 'table'].includes(draft.value.chart.kind))
const tables = ref<TableChoice[]>()
const tablesError = ref('')
const schemaError = ref('')
const columns = ref<SchemaColumn[]>([])
const dbCredentials = ref<{ id: string; name: string; kind: string }[]>([])
const dbSchemas = ref<string[]>([])
const dbTables = ref<string[]>([])
const catalogLoading = ref(false)
const catalogError = ref('')
const loadingSchema = ref(false)
const filterModel = ref<FilterGroup>(toUiFilters(draft.value.query.filters))

const previewLoading = ref(false)
const previewError = ref('')
const previewResult = ref<QueryResult>()
const manualColumnName = ref('')
const newJsonColumn = ref('')
const newJsonPath = ref('')
const newJsonLabel = ref('')
const jsonSamples = ref<Record<string, unknown[]>>({})
const dragColIndex = ref<number | null>(null)
const dragOverColIndex = ref<number | null>(null)
const editingRowIndex = ref<number | null>(null)
const editJsonPath = ref('')
const editJsonLabel = ref('')
let previewTimer: ReturnType<typeof setTimeout> | undefined
let previewAbort: AbortController | undefined
let catalogAbort: AbortController | undefined

const isDatabase = computed(() => draft.value.source.kind === 'database')
const isKv = computed(() => draft.value.source.kind === 'kv_store')
const measureOptions = computed(() => MEASURE_OPS.filter(op => op.value !== 'last' || draft.value.chart.kind === 'stat'))
const lastValue = computed(() => draft.value.query.measures[0]?.op === 'last')
const acceptsKv = (kind: string) => ['stat', 'gauge', 'table'].includes(kind)
function moveSelection(index: number, direction: number) {
  const source = draft.value.source
  if (source.kind !== 'kv_store') return
  const [item] = source.selections.splice(index, 1)
  if (item) source.selections.splice(index + direction, 0, item)
}

const tableOptions = computed<TableChoice[]>(() => {
  const id = draft.value.source.kind === 'internal_table' ? draft.value.source.table_id : ''
  const options = tables.value ?? []
  return !tables.value || !id || options.some((t) => t.value === id)
    ? options
    : [...options, { value: id, label: 'Unavailable table' }]
})
const credentialOptions = computed<Option[]>(() =>
  dbCredentials.value.map((c) => ({ value: c.id, label: `${c.name} (${c.kind})` })),
)
const schemaOptions = computed<Option[]>(() =>
  dbSchemas.value.map((s) => ({ value: s, label: s })),
)
const dbTableOptions = computed<Option[]>(() =>
  dbTables.value.map((t) => ({ value: t, label: t })),
)
const allColumnOptions = computed<Option[]>(() =>
  columns.value.map((c) => ({
    value: c.id,
    label: c.nativeType ? `${c.name} (${c.nativeType})` : `${c.name} (${c.kind})`,
  })),
)
const groupableColumns = computed<Option[]>(() =>
  columns.value
    .filter((c) => !NON_GROUPABLE_KINDS.has(c.kind))
    .map((c) => ({ value: c.id, label: `${c.name} (${c.nativeType || c.kind})` })),
)
const jsonColumns = computed<Option[]>(() =>
  columns.value
    .filter((c) => c.kind === 'json')
    .map((c) => ({ value: c.id, label: `${c.name} (${c.nativeType || c.kind})` })),
)
const jsonSourceOptions = computed<Option[]>(() =>
  jsonColumns.value.length ? jsonColumns.value : allColumnOptions.value,
)
const dimensionColumns = computed<Option[]>(() =>
  columns.value
    .filter((c) => c.kind === 'json' || !NON_GROUPABLE_KINDS.has(c.kind))
    .map((c) => ({ value: c.id, label: `${c.name} (${c.nativeType || c.kind})` })),
)
const displayDimensions = computed<Dimension[]>(() =>
  draft.value.query.dimensions.length
    ? draft.value.query.dimensions
    : [{ column: '', kind: timeSeries.value ? 'time_bucket' : 'category' }],
)
const numericColumns = computed<Option[]>(() =>
  columns.value
    .filter((c) => NUMERIC_KINDS.has(c.kind) || c.kind === 'json')
    .map((c) => ({ value: c.id, label: `${c.name} (${c.nativeType || c.kind})` })),
)
const temporalColumns = computed<Option[]>(() =>
  columns.value
    .filter((c) => TEMPORAL_KINDS.has(c.kind))
    .map((c) => ({ value: c.id, label: `${c.name} (${c.nativeType || c.kind})` })),
)
const timeColumnOptions = computed<Option[]>(() => [
  { value: '', label: 'None (not filtered by time)' },
  ...temporalColumns.value,
])
const lastDefault = computed(() => draft.value.query.time_column
  ? 'Use time column' : isDatabase.value ? 'Choose an order column' : 'Table row order')
function setLastOrder(index: number, field?: string) {
  const sort = draft.value.query.sort
  if (!field) sort.splice(index)
  else {
    sort[index] = { field, direction: 'desc' }
    if (sort[1]?.field === sort[0]?.field) sort.splice(1)
  }
}
const timeZoneOptions = computed<Option[]>(() => [
  { value: '', label: 'Inherit dashboard / tenant' },
  ...COMMON_TIME_ZONES.map((tz) => ({ value: tz, label: tz })),
])

const sortFieldOptions = computed<Option[]>(() => {
  const opts: Option[] = [{ value: '', label: 'Default order' }]
  if (draft.value.chart.kind === 'table' && draft.value.query.measures.length === 0) {
    for (const col of columns.value) {
      if (draft.value.query.columns.includes(col.id)) {
        opts.push({ value: col.id, label: col.name })
      }
    }
  } else {
    for (const d of draft.value.query.dimensions) {
      if (d.kind === 'expression') {
        opts.push({ value: `d${draft.value.query.dimensions.indexOf(d)}`, label: d.label || 'Expression' })
        continue
      }
      if (!d.column) continue
      const label = columns.value.find((c) => c.id === d.column)?.name ?? d.column
      opts.push({ value: d.column, label })
    }
    draft.value.query.measures.forEach((m, i) => {
      opts.push({ value: `m${i}`, label: m.label || MEASURE_OPS.find((o) => o.value === m.op)?.label || m.op })
    })
  }
  return opts
})

const columnKind = (id?: string) => columns.value.find((c) => c.id === id)?.kind ?? ''
const isJsonColumn = (id?: string) => columnKind(id) === 'json'

const textOperators: Option[] = [
  { value: 'contains', label: 'contains' },
  { value: 'not_contains', label: 'not contains' },
  { value: 'starts_with', label: 'starts with' },
  { value: 'not_starts_with', label: 'not starts with' },
  { value: 'ends_with', label: 'ends with' },
  { value: 'not_ends_with', label: 'not ends with' },
]

const filterOperators = (field: string): Option[] => {
  const kind = columnKind(field)
  if (isDatabase.value) {
    const ops: Option[] = [
      { value: 'equal', label: 'equals' },
      { value: 'not_equal', label: 'not equals' },
      ...textOperators,
      { value: 'less', label: 'less than' },
      { value: 'greater', label: 'greater than' },
      { value: 'range', label: 'between' },
      { value: 'empty', label: 'is empty' },
      { value: 'not_empty', label: 'is not empty' },
    ]
    // Panels saved before `not_equal` keep skipping empty values.
    if (JSON.stringify(props.panel.query.filters ?? {}).includes('"operator":"ne"')) {
      ops.push({ value: 'ne', label: 'not equals, skip empty' })
    }
    return ops
  }
  const ops: Option[] = [
    { value: 'empty', label: 'is empty' },
    { value: 'not_empty', label: 'is not empty' },
  ]
  if (kind === 'boolean') {
    ops.push({ value: 'is_true', label: 'is true' }, { value: 'is_false', label: 'is false' })
  } else if (kind === 'multi_select' || kind === 'tags') {
    ops.push(
      { value: 'contains_any', label: 'contains any' },
      { value: 'contains_all', label: 'contains all' },
      { value: 'contains_none', label: 'contains none' },
    )
  } else {
    ops.push({ value: 'equal', label: 'equals' }, { value: 'not_equal', label: 'not equals' })
    if (kind === 'text' || kind === 'varchar') {
      ops.push(...textOperators)
    }
    if (NUMERIC_KINDS.has(kind) || TEMPORAL_KINDS.has(kind) || kind === 'time') {
      ops.push(
        { value: 'less', label: 'less than' },
        { value: 'greater', label: 'greater than' },
        { value: 'range', label: 'between' },
      )
    }
  }
  return ops
}

function toUiFilters(group?: DashboardFilterGroup): FilterGroup {
  if (!group) return { id: 'root', kind: 'group', combinator: 'and', children: [] }
  let seq = 0
  const mapGroup = (g: DashboardFilterGroup): FilterGroup => ({
    id: `g-${++seq}`,
    kind: 'group',
    combinator: g.combinator,
    children: g.children.map((c) => {
      if ('combinator' in c) return mapGroup(c)
      return {
        id: `c-${++seq}`,
        kind: 'condition',
        field: c.column,
        operator: c.operator,
        operands: c.operator === 'range'
          ? { value: c.value ?? '', upper: c.upper ?? '' }
          : (c.value ?? ''),
      } satisfies FilterCondition
    }),
  })
  return mapGroup(group)
}

function fromUiFilters(group: FilterGroup): DashboardFilterGroup | undefined {
  const mapGroup = (g: FilterGroup): DashboardFilterGroup | undefined => {
    const children: (DashboardFilterGroup | DashboardFilterCondition)[] = []
    for (const c of g.children) {
      if (c.kind === 'group') {
        const nested = mapGroup(c)
        if (nested) children.push(nested)
      } else if (c.field && c.operator) {
        if (c.operator === 'range' && c.operands && typeof c.operands === 'object') {
          const op = c.operands as { value?: unknown; upper?: unknown }
          children.push({ column: c.field, operator: c.operator, value: op.value ?? '', upper: op.upper ?? '' })
        } else {
          children.push({
            column: c.field,
            operator: c.operator,
            value: c.operands ?? '',
          })
        }
      }
    }
    return children.length ? { combinator: g.combinator, children } : undefined
  }
  return mapGroup(group)
}

function operandInputType(field?: string): string {
  const kind = columnKind(field)
  if (kind === 'date') return 'date'
  if (kind === 'datetime' || kind === 'timestamp') return 'datetime-local'
  if (NUMERIC_KINDS.has(kind)) return 'number'
  return 'text'
}

function rangeOperand(operands: unknown, side: 'value' | 'upper'): string {
  if (operands && typeof operands === 'object' && side in operands) {
    return String((operands as Record<string, unknown>)[side] ?? '')
  }
  return ''
}

function updateRangeOperand(operands: unknown, side: 'value' | 'upper', value: string) {
  const base = operands && typeof operands === 'object'
    ? { ...(operands as Record<string, unknown>) }
    : { value: '', upper: '' }
  base[side] = value
  return base
}

async function fetchCatalog(
  credentialId: string,
  namespace?: string,
  relation?: string,
): Promise<{ names: string[]; columns: { name: string; nativeType: string }[] }> {
  catalogAbort?.abort()
  const controller = new AbortController()
  catalogAbort = controller
  const signal = controller.signal
  catalogLoading.value = true
  catalogError.value = ''
  const allNames: string[] = []
  const allColumns: { name: string; nativeType: string }[] = []
  let offset = 0
  try {
    // Server enforces limit in 1..=50; page through up to 5 pages (250 entries).
    for (let page = 0; page < 5; page++) {
      const started = await credentialClient.beginDatabaseCatalog({
        credentialId,
        namespace,
        relation,
        search: '',
        offset,
        limit: 50,
      }, { signal })
      let nextOffset: number | undefined
      let finished = false
      for (let i = 0; i < 30; i++) {
        if (signal.aborted) return { names: [], columns: [] }
        const res = await credentialClient.getDatabaseCatalog({ jobId: started.jobId }, { signal })
        if (res.status === 'succeeded') {
          allNames.push(...res.names)
          allColumns.push(...res.columns.map((c) => ({ name: c.name, nativeType: c.nativeType })))
          nextOffset = res.nextOffset
          finished = true
          break
        }
        if (res.status === 'failed') {
          catalogError.value = res.error || 'Could not browse database catalog.'
          return { names: allNames, columns: allColumns }
        }
        await new Promise((r) => setTimeout(r, 350))
      }
      if (!finished) {
        catalogError.value = 'Catalog lookup timed out. You can still type names manually.'
        break
      }
      if (nextOffset === undefined) break
      offset = nextOffset
    }
    return { names: allNames, columns: allColumns }
  } catch (err) {
    if (!signal.aborted) catalogError.value = errorMessage(err)
    return { names: allNames, columns: allColumns }
  } finally {
    if (catalogAbort === controller) catalogLoading.value = false
  }
}

async function loadTables() {
  tablesError.value = ''
  try {
    tables.value = tableChoices(await tableClient.listTables({ includeFolders: true }))
  } catch (err) {
    tables.value = undefined
    tablesError.value = errorMessage(err)
  }
}

async function loadSources() {
  await loadTables()
  if (auth.editor) {
    try {
      const res = await credentialClient.listCredentials({})
      dbCredentials.value = res.credentials
        .filter((c) => ['postgres', 'mysql', 'mssql'].includes(c.type))
        .map((c) => ({ id: c.id, name: c.name, kind: c.type }))
    } catch {
      dbCredentials.value = []
    }
  }
}

async function loadJsonSamples(tableId: string) {
  if (!tableId) {
    jsonSamples.value = {}
    return
  }
  const jCols = columns.value.filter((c) => c.kind === 'json')
  if (!jCols.length) {
    jsonSamples.value = {}
    return
  }
  try {
    const res = await tableClient.listRows({ tableId, limit: 5 })
    if (draft.value.source.kind !== 'internal_table' || draft.value.source.table_id !== tableId) return
    const byCol: Record<string, unknown[]> = {}
    for (const col of jCols) {
      byCol[col.id] = res.rows
        .map((r) => r.valuesJson[col.id])
        .filter((v): v is string => typeof v === 'string' && v.length > 0)
    }
    jsonSamples.value = byCol
  } catch {
    jsonSamples.value = {}
  }
}

let schemaRequest = 0

async function loadTableSchema(tableId: string) {
  // A slow response must not replace the columns of a table selected later.
  const request = ++schemaRequest
  columns.value = []
  jsonSamples.value = {}
  schemaError.value = ''
  loadingSchema.value = !!tableId
  if (!tableId) return
  try {
    const res = await tableClient.getTable({ tableId })
    if (request !== schemaRequest) return
    columns.value = (res.schema?.columns ?? []).map((c) => ({
      id: c.id,
      name: c.spec?.name || c.key,
      kind: (c.spec ? InternalColumnKind[c.spec.kind] : 'VARCHAR')?.toLowerCase() ?? 'varchar',
    }))
    const { dimensions } = draft.value.query
    const refreshed = dimensions.map((d) => refreshExpressionNames(d, columns.value))
    if (refreshed.some((d, i) => d !== dimensions[i])) draft.value.query.dimensions = refreshed
    void loadJsonSamples(tableId)
  } catch (err) {
    if (request === schemaRequest) schemaError.value = errorMessage(err)
  } finally {
    if (request === schemaRequest) loadingSchema.value = false
  }
}

async function browseDbSchemas(credentialId: string) {
  if (!credentialId) return
  const res = await fetchCatalog(credentialId)
  dbSchemas.value = res.names
  if (draft.value.source.kind === 'database' && !draft.value.source.schema && res.names[0]) {
    draft.value.source.schema = res.names[0]
  }
  if (draft.value.source.kind === 'database' && draft.value.source.schema) {
    await browseDbTables(credentialId, draft.value.source.schema)
  }
}

async function browseDbTables(credentialId: string, schema: string) {
  if (!credentialId || !schema) return
  const res = await fetchCatalog(credentialId, schema)
  dbTables.value = res.names
  if (draft.value.source.kind === 'database' && draft.value.source.table) {
    await browseDbColumns(credentialId, schema, draft.value.source.table)
  }
}

async function browseDbColumns(credentialId: string, schema: string, table: string) {
  if (!credentialId || !schema || !table) return
  const res = await fetchCatalog(credentialId, schema, table)
  columns.value = res.columns.map((c) => ({
    id: c.name,
    name: c.name,
    kind: classifyDbColumnKind(c.nativeType),
    nativeType: c.nativeType,
  }))
}

const hasDataSettings = computed(() => {
  const { query } = draft.value
  return !!(query.columns.length || query.json_columns?.length || query.split_by || query.sort.length || query.time_column
    || filterModel.value.children.length
    || query.dimensions.some((d) => d.column || d.expression)
    || query.measures.some((m) => m.column))
})

/** Column IDs belong to one table, so another table starts without them. */
function resetQuery() {
  draft.value.query = {
    columns: [],
    dimensions: scalar.value || draft.value.chart.kind === 'table'
      ? []
      : [{ column: '', kind: timeSeries.value ? 'time_bucket' : 'category' }],
    measures: [{ op: 'count_rows' }],
    bucket: 'auto',
    sort: [],
  }
  while (draft.value.query.measures.length < minMeasures.value) addMeasure()
  filterModel.value = toUiFilters(undefined)
}

async function selectTable(tableId: string | undefined) {
  const { source } = draft.value
  if (!tableId || source.kind !== 'internal_table' || source.table_id === tableId) return
  if (hasDataSettings.value && !await confirm({
    title: 'Switch table?',
    message: 'Clear columns, measures, grouping, filters, sorting and the time column. Keep the title, chart type and display settings.',
    confirmLabel: 'Switch table',
  })) return
  if (draft.value.source !== source) return
  if (hasDataSettings.value) resetQuery()
  draft.value.source = { kind: 'internal_table', table_id: tableId }
}

async function setSourceKind(kind: Panel['source']['kind']) {
  if (kind === draft.value.source.kind) return
  if (kind === 'kv_store' && !acceptsKv(draft.value.chart.kind)) return
  const source = draft.value.source
  if ((hasDataSettings.value || draft.value.display.stat?.missing || draft.value.display.stat?.property_missing
    || (source.kind === 'kv_store' && source.selections.some(s => s.key || s.path || s.length))
    || (source.kind === 'internal_table' && source.table_id) || (source.kind === 'database' && source.credential_id)) && !await confirm({
    title: 'Switch source?',
    message: 'Remove the current selections, query and source-specific fallback labels. Keep compatible display options.',
    confirmLabel: 'Switch source',
  })) return
  if (source !== draft.value.source) return
  if (draft.value.display.stat) {
    delete draft.value.display.stat.missing
    delete draft.value.display.stat.property_missing
  }
  catalogAbort?.abort()
  catalogError.value = ''
  columns.value = []
  if (kind === 'kv_store') {
    draft.value.source = { kind, selections: [{ key: '' }] }
    resetQuery()
    draft.value.query.measures = []
    return
  } else if (kind === 'internal_table') {
    draft.value.source = { kind: 'internal_table', table_id: '' }
  } else {
    const firstCred = dbCredentials.value[0]?.id ?? ''
    draft.value.source = {
      kind: 'database',
      credential_id: firstCred,
      schema: '',
      table: '',
    }
    if (firstCred) void browseDbSchemas(firstCred)
  }
  resetQuery()
}

async function setChartKind(kind: Panel['chart']['kind']) {
  const { query, chart, source, display } = draft.value
  if (chart.kind === kind) return
  if (source.kind === 'kv_store' && !acceptsKv(kind)) return
  const changingToScalar = kind === 'stat' || kind === 'gauge'
  const losesQuery = source.kind !== 'kv_store' && changingToScalar && (query.dimensions.length || query.columns.length || query.json_columns?.length
    || query.split_by || query.sort.length || query.measures.length > 1)
  const losesLast = lastValue.value && kind !== 'stat'
  if (display.stat || (source.kind === 'kv_store' && source.selections.length > 1) || losesQuery || losesLast) {
    if (!await confirm({
      title: kind === 'stat' ? 'Switch to single value?' : kind === 'gauge' ? 'Switch to gauge?' : 'Switch chart?',
      message: [
        display.stat && 'Remove Single value formatting rules.',
        losesLast && 'Replace Last value with Count rows and clear the row order.',
        source.kind === 'kv_store' && source.selections.length > 1 && 'Keep only the first KV selection.',
        losesQuery && !losesLast && 'Keep the first measure, filters and time column. Remove other measures, grouping, split, row columns and sorting.',
      ].filter(Boolean).join(' '),
      confirmLabel: 'Switch',
    })) return
    delete display.stat
    if (losesLast) {
      query.measures = [{ op: 'count_rows' }]
      query.sort = []
    }
  }
  if (props.creating && !headerChoiceMade.value) draft.value.hide_header = kind === 'stat'
  if (source.kind === 'kv_store') {
    if (kind !== 'table') source.selections.splice(1)
    draft.value.chart = kind === 'table' ? { kind, page_size: 50 } : kind === 'gauge' ? { kind, min: 0, max: 100 } : { kind: 'stat' }
    return
  }
  if (kind === 'stat' || kind === 'gauge') {
    draft.value.query = {
      ...query, columns: [], json_columns: [], dimensions: [], split_by: undefined, sort: [],
      measures: [query.measures[0] ?? { op: 'count_rows' }],
    }
    draft.value.chart = kind === 'stat' ? { kind } : { kind, min: 0, max: 100 }
    return
  }
  if (kind === 'line' || kind === 'area') {
    if (chart.kind === 'line' || chart.kind === 'area') {
      draft.value.chart = { ...chart, kind }
      return
    }
    draft.value.chart = { kind, show_points: true, connect_gaps: false }
    const column = query.time_column || temporalColumns.value[0]?.value || ''
    query.dimensions = [{ column, kind: 'time_bucket' }]
    query.columns = []
    delete query.json_columns
    query.sort = []
    if (!query.measures.length) addMeasure()
    return
  }
  if (kind === 'table') {
    draft.value.chart = { kind, page_size: 25 }
    query.split_by = undefined
    return
  }
  if (kind === 'bar') {
    draft.value.chart = { kind, horizontal: false, mode: 'grouped' }
    query.dimensions = query.dimensions.slice(0, 1)
  } else {
    draft.value.chart = kind === 'pie' ? { kind, donut: true } : { kind }
    query.split_by = undefined
    query.columns = []
    delete query.json_columns
    query.sort = []
    query.dimensions = query.dimensions.filter((d) => d.kind !== 'time_bucket').slice(0, hierarchy.value ? 3 : 1)
    if (!multipleMeasures.value) query.measures = query.measures.slice(0, 1)
  }
  if (!query.dimensions.length) query.dimensions = [{ column: groupableColumns.value[0]?.value ?? '', kind: 'category' }]
  while (query.measures.length < minMeasures.value) addMeasure()
}

function updateDimension(idx: number, patch: Partial<Dimension>) {
  const next = [...draft.value.query.dimensions]
  const current = next[idx] ?? { column: '', kind: timeSeries.value ? 'time_bucket' : 'category' }
  const updated: Dimension = { ...current, ...patch }
  if (patch.column !== undefined && !isJsonColumn(patch.column) && patch.json_path === undefined) {
    delete updated.json_path
  }
  if (updated.json_path === '') delete updated.json_path
  next[idx] = updated
  draft.value.query.dimensions = next
}

const dimensionKinds = computed<Option[]>(() => [
  { value: 'category', label: 'Column' },
  ...['bar', 'table'].includes(draft.value.chart.kind) ? [{ value: 'time_bucket', label: 'Time bucket' }] : [],
  { value: 'expression', label: 'Expression' },
])

/** The one column a grouping uses, if there is exactly one. */
function dimensionColumn(dim: Dimension): SchemaColumn | undefined {
  if (dim.kind !== 'expression') return columns.value.find((c) => c.id === dim.column)
  const names = expressionColumns(dim.expression ?? '')
  const id = dim.columns?.[names[0] ?? '']
  return names.length === 1 ? columns.value.find((c) => c.id === id) : undefined
}

function setDimension(idx: number, dimension: Dimension) {
  const next = [...draft.value.query.dimensions]
  next[idx] = dimension
  draft.value.query.dimensions = next
}

function setExpression(idx: number, expression: string) {
  const current = draft.value.query.dimensions[idx]
  if (current?.kind === 'expression' && current.expression === expression) return
  const next: Dimension = {
    column: '', kind: 'expression', expression,
    columns: mapExpressionColumns(expression, columns.value, current?.columns),
  }
  if (current?.label) next.label = current.label
  setDimension(idx, next)
}

function setDimensionKind(idx: number, dim: Dimension, kind: Dimension['kind']) {
  if (kind === dim.kind) return
  const column = dimensionColumn(dim)
  if (kind === 'expression') setExpression(idx, starterExpression(column))
  else if (dim.kind === 'expression') {
    const fits = column && (kind === 'category' ? !NON_GROUPABLE_KINDS.has(column.kind) : TEMPORAL_KINDS.has(column.kind))
    setDimension(idx, { column: fits ? column.id : '', kind })
  } else updateDimension(idx, { kind })
}

const datePartOptions = (dim: Dimension) => {
  const column = dimensionColumn(dim)
  if (!column || !TEMPORAL_KINDS.has(column.kind)) return []
  return [
    ...['bar', 'table'].includes(draft.value.chart.kind) && column.kind !== 'date'
      ? [{ value: 'timeline', label: 'Hour on the timeline', active: dim.kind === 'time_bucket' && draft.value.query.bucket === 'hour' }] : [],
    ...DATE_PARTS.filter((p) => p.value !== 'hour' || column.kind !== 'date')
      .map((p) => ({ ...p, active: dim.expression === datePartExpression(column.name, p.code) })),
  ]
}

function chooseDatePart(idx: number, dim: Dimension, value: string) {
  const column = dimensionColumn(dim)
  if (!column) return
  const part = DATE_PARTS.find((p) => p.value === value)
  if (part) {
    setExpression(idx, datePartExpression(column.name, part.code))
    return
  }
  setDimension(idx, { column: column.id, kind: 'time_bucket' })
  draft.value.query.bucket = 'hour'
  // Time buckets divide the selected range, so they need its column.
  draft.value.query.time_column ||= column.id
}

function expressionIssue(dim: Dimension): string {
  if (!columns.value.length) return ''
  const missing = expressionColumns(dim.expression ?? '')
    .filter((name) => !columns.value.some((c) => c.id === (dim.columns?.[name] ?? '')))
  return missing.length ? `This source has no column ${missing.map((n) => `“${n}”`).join(', ')}.` : ''
}

// Offers the columns of this source for `$json` in the expression editor.
provide(expressionInputPage, computed(() => ({
  nodeId: '', sourceNodeId: '', sourcePort: '', offset: 0, label: 'Source row',
  items: [Object.fromEntries(columns.value.map((c) => [c.name, null]))],
})))

function addMeasure() {
  if (draft.value.query.measures.length >= 5) return
  draft.value.query.split_by = undefined
  draft.value.query.measures = [...draft.value.query.measures, { op: 'count_rows' }]
}

function updateMeasure(idx: number, patch: Partial<Measure>) {
  const next = [...draft.value.query.measures]
  const current = next[idx] ?? { op: 'count_rows' as MeasureOp }
  const updated: Measure = { ...current, ...patch }
  if (current.op === 'last' && updated.op !== 'last') draft.value.query.sort = []
  if (patch.op === 'count_rows') {
    delete updated.column
    delete updated.json_path
  }
  if (patch.column !== undefined && !isJsonColumn(patch.column) && patch.json_path === undefined) {
    delete updated.json_path
  }
  if (updated.json_path === '') delete updated.json_path
  next[idx] = updated
  draft.value.query.measures = next
}

const rowTableItems = computed(() => mergedRowTableItems(draft.value.query))
const activeJsonColumn = computed(() => newJsonColumn.value.trim() || jsonColumns.value[0]?.value || '')

function suggestedJsonPaths(colId?: string): DiscoveredJsonPath[] {
  if (!colId) return []
  const samples: unknown[] = [...(jsonSamples.value[colId] ?? [])]
  // Also harvest live preview cells when the JSON column is visible (supports external DBs too).
  if (previewResult.value) {
    const colIdx = previewResult.value.columns.findIndex((c) => c.source_column === colId && !c.key.startsWith('j'))
    if (colIdx >= 0) {
      for (const row of previewResult.value.rows.slice(0, 5)) {
        if (row[colIdx] !== null && row[colIdx] !== undefined) samples.push(row[colIdx])
      }
    }
  }
  return samples.length ? discoverJsonPaths(samples) : []
}

const isJsonPathAdded = (colId: string, path: string) =>
  (draft.value.query.json_columns ?? []).some((jc) => jc.column === colId && jc.path === path)

function addJsonColumn(overridePath?: string) {
  const col = activeJsonColumn.value
  const path = (overridePath ?? newJsonPath.value).trim()
  if (!col || !path) return
  if (isJsonPathAdded(col, path)) return
  const entry: JsonColumnSpec = { column: col, path }
  const label = overridePath ? '' : newJsonLabel.value.trim()
  if (label) entry.label = label
  applyRowTableItems(draft.value.query, [...rowTableItems.value, { kind: 'json', spec: entry }])
  if (!overridePath) {
    newJsonPath.value = ''
    newJsonLabel.value = ''
  }
}

function startEditRowItem(index: number) {
  const item = rowTableItems.value[index]
  if (!item || item.kind !== 'json') return
  editingRowIndex.value = index
  editJsonPath.value = item.spec.path
  editJsonLabel.value = item.spec.label ?? ''
}

function cancelEditRowItem() {
  editingRowIndex.value = null
  editJsonPath.value = ''
  editJsonLabel.value = ''
}

function saveEditRowItem(index: number) {
  const list = [...rowTableItems.value]
  const current = list[index]
  const path = editJsonPath.value.trim()
  if (!current || current.kind !== 'json' || !path) return
  const nextSpec: JsonColumnSpec = { column: current.spec.column, path }
  const label = editJsonLabel.value.trim()
  if (label) nextSpec.label = label
  list[index] = { kind: 'json', spec: nextSpec }
  applyRowTableItems(draft.value.query, list)
  cancelEditRowItem()
}

function onColDragStart(index: number, event: DragEvent) {
  dragColIndex.value = index
  if (event.dataTransfer) {
    event.dataTransfer.effectAllowed = 'move'
    event.dataTransfer.setData('text/plain', String(index))
  }
}

function onColDragOver(index: number) {
  if (dragColIndex.value === null || dragColIndex.value === index) return
  dragOverColIndex.value = index
}

function onColDrop(targetIndex: number) {
  const from = dragColIndex.value
  dragColIndex.value = null
  dragOverColIndex.value = null
  if (from === null || from === targetIndex) return
  const list = [...rowTableItems.value]
  const [moved] = list.splice(from, 1)
  if (!moved) return
  list.splice(targetIndex, 0, moved)
  cancelEditRowItem()
  applyRowTableItems(draft.value.query, list)
}

function onColDragEnd() {
  dragColIndex.value = null
  dragOverColIndex.value = null
}

function removeMeasure(idx: number) {
  draft.value.query.measures = draft.value.query.measures.filter((_, i) => i !== idx)
}

function toggleRowColumn(id: string) {
  const items = rowTableItems.value
  const existingIdx = items.findIndex((item) => item.kind === 'regular' && item.column === id)
  if (existingIdx >= 0) {
    applyRowTableItems(draft.value.query, items.filter((_, i) => i !== existingIdx))
  } else {
    applyRowTableItems(draft.value.query, [...items, { kind: 'regular', column: id }])
  }
}

function addManualRowColumn() {
  const name = manualColumnName.value.trim()
  if (!name) return
  if (!draft.value.query.columns.includes(name)) {
    applyRowTableItems(draft.value.query, [...rowTableItems.value, { kind: 'regular', column: name }])
  }
  manualColumnName.value = ''
}

function moveRowItem(index: number, delta: number) {
  const list = [...rowTableItems.value]
  const target = index + delta
  if (target < 0 || target >= list.length) return
  const [moved] = list.splice(index, 1)
  list.splice(target, 0, moved!)
  cancelEditRowItem()
  applyRowTableItems(draft.value.query, list)
}

function removeRowItem(index: number) {
  cancelEditRowItem()
  applyRowTableItems(draft.value.query, rowTableItems.value.filter((_, i) => i !== index))
}

function columnLabel(id: string): string {
  return columns.value.find((c) => c.id === id)?.name ?? id
}

function selectAllRowColumns() {
  const existing = new Set(draft.value.query.columns)
  const additions = columns.value
    .filter((c) => !existing.has(c.id))
    .map((c) => ({ kind: 'regular' as const, column: c.id }))
  applyRowTableItems(draft.value.query, [...rowTableItems.value, ...additions])
}

function clearRowColumns() {
  applyRowTableItems(draft.value.query, [])
}

function addDimension() {
  if (draft.value.query.dimensions.length >= 3) return
  draft.value.query.dimensions = [...draft.value.query.dimensions, { column: '', kind: 'category' }]
}

function removeDimension(idx: number) {
  draft.value.query.dimensions = draft.value.query.dimensions.filter((_, i) => i !== idx)
}

function setTableMode(mode: 'rows' | 'grouped') {
  if (mode === 'rows') {
    draft.value.query.measures = []
    draft.value.query.dimensions = []
    if (!draft.value.query.columns.length && columns.value.length) {
      draft.value.query.columns = columns.value.slice(0, 5).map((c) => c.id)
    }
  } else {
    draft.value.query.columns = []
    delete draft.value.query.json_columns
    if (!draft.value.query.measures.length) {
      draft.value.query.measures = [{ op: 'count_rows' }]
    }
    if (!draft.value.query.dimensions.length) {
      const firstCat = groupableColumns.value[0]?.value ?? ''
      draft.value.query.dimensions = [{ column: firstCat, kind: 'category' }]
    }
  }
}

function setHeightPreset(value?: string) {
  const preset = HEIGHT_OPTIONS.find(h => h.value === value)
  if (!preset) return
  draft.value.height = preset.value
  delete draft.value.height_px
}

function setCustomHeightPx(event: Event) {
  const input = event.target
  if (!(input instanceof HTMLInputElement)) return
  const num = input.valueAsNumber
  if (!Number.isFinite(num)) {
    delete draft.value.height_px
    return
  }
  draft.value.height_px = Math.min(MAX_PANEL_HEIGHT_PX, Math.max(MIN_PANEL_HEIGHT_PX, Math.round(num)))
  input.value = String(draft.value.height_px)
}

function setSort(field: string | undefined, direction?: SortDirection) {
  if (!field) {
    draft.value.query.sort = []
    return
  }
  draft.value.query.sort = [{
    field,
    direction: direction ?? draft.value.query.sort[0]?.direction ?? 'desc',
  }]
}

function operandNeedsInput(op?: string): boolean {
  return !!op && !['empty', 'not_empty', 'is_true', 'is_false'].includes(op)
}

function schedulePreview() {
  if (!props.open) return
  previewAbort?.abort()
  previewResult.value = undefined
  previewError.value = ''
  previewLoading.value = true
  clearTimeout(previewTimer)
  previewTimer = setTimeout(() => { void runPreview() }, 320)
}

async function runPreview() {
  const started = Date.now()
  clearTimeout(previewTimer)
  previewAbort?.abort()
  previewAbort = new AbortController()
  const signal = previewAbort.signal
  previewResult.value = undefined

  previewLoading.value = false
  if (draft.value.source.kind === 'internal_table' && !draft.value.source.table_id) {
    previewResult.value = undefined
    previewError.value = 'Select a table to preview.'
    return
  }
  if (draft.value.source.kind === 'database' && (!draft.value.source.credential_id || !draft.value.source.table.trim())) {
    previewResult.value = undefined
    previewError.value = 'Select a credential and table to preview.'
    return
  }

  previewLoading.value = true
  previewError.value = ''
  try {
    const res = await dashboardClient.previewPanel({
      dashboardTimeZone: props.dashboardTimeZone ?? '',
      panelJson: JSON.stringify({
        ...draft.value,
        query: isKv.value ? {} : { ...draft.value.query, filters: fromUiFilters(filterModel.value) },
      }),
      rangeJson: JSON.stringify(props.range),
      page: 0,
      bypassCache: false,
    }, { signal })
    if (signal.aborted) return
    const outcome = res.outcome
    if (!outcome) {
      previewError.value = 'No preview response received.'
      return
    }
    if (outcome.status === PanelQueryStatus.READY) {
      previewResult.value = draft.value.source.kind === 'kv_store'
        ? parseKvResult(outcome.resultJson, draft.value.source.selections.length)
        : JSON.parse(outcome.resultJson) as QueryResult
      const delay = expiryDelay(previewResult.value, Date.now() - started)
      if (delay !== undefined) {
        if (!delay) previewResult.value = undefined
        previewTimer = setTimeout(schedulePreview, Math.min(delay, 2147483647))
      }
    } else if (outcome.status === PanelQueryStatus.PENDING && outcome.queryId) {
      await pollPreview(outcome.queryId, signal)
    } else {
      previewResult.value = undefined
      previewError.value = outcome.errorMessage || 'Preview failed.'
    }
  } catch (err) {
    if (!signal.aborted) {
      previewResult.value = undefined
      previewError.value = errorMessage(err)
    }
  } finally {
    if (!signal.aborted) previewLoading.value = false
  }
}

async function pollPreview(queryId: string, signal: AbortSignal) {
  for (let i = 0; i < 30; i++) {
    if (signal.aborted) return
    await new Promise((r) => setTimeout(r, 500))
    if (signal.aborted) return
    const res = await dashboardClient.getDashboardQueryResult({ queryId }, { signal })
    if (signal.aborted) return
    const outcome = res.outcome
    if (outcome?.status === PanelQueryStatus.READY) {
      previewResult.value = JSON.parse(outcome.resultJson) as QueryResult
      return
    }
    if (outcome?.status === PanelQueryStatus.FAILED) {
      previewResult.value = undefined
      previewError.value = outcome.errorMessage || 'Database query failed.'
      return
    }
  }
  previewError.value = 'Database query is still running; try again shortly.'
}

function submit() {
  draft.value.query.filters = fromUiFilters(filterModel.value)
  emit('save', clonePanel(draft.value))
  emit('update:open', false)
}

watch(() => props.open, async (open, _, onCleanup) => {
  if (!open) return
  let closed = false
  onCleanup(() => {
    closed = true
    previewAbort?.abort()
    catalogAbort?.abort()
    clearTimeout(previewTimer)
  })
  draft.value = clonePanel(props.panel)
  headerChoiceMade.value = false
  filterModel.value = toUiFilters(draft.value.query.filters)
  previewResult.value = undefined
  previewError.value = ''
  dbSchemas.value = []
  dbTables.value = []
  await loadSources()
  if (closed) return
  if (draft.value.source.kind === 'internal_table') {
    await loadTableSchema(draft.value.source.table_id)
  } else if (draft.value.source.kind === 'database' && draft.value.source.credential_id) {
    await browseDbSchemas(draft.value.source.credential_id)
  }
  if (!closed) schedulePreview()
}, { immediate: true })

watch(
  () => draft.value.source.kind === 'internal_table' ? draft.value.source.table_id : '',
  (tableId) => {
    if (draft.value.source.kind === 'internal_table') {
      void loadTableSchema(tableId)
    }
  },
)

watch([draft, filterModel, () => props.range, () => props.dashboardTimeZone], schedulePreview, { deep: true })
</script>

<template>
  <Dialog
    :open="open"
    @update:open="emit('update:open', $event)"
  >
    <DialogContent class="flex h-[92dvh] w-[calc(100vw-2rem)] max-w-none flex-col gap-0 overflow-hidden p-0 sm:max-w-[min(96vw,76rem)]">
      <DialogHeader class="shrink-0 border-b px-6 py-3.5 pr-12">
        <DialogTitle>Edit panel</DialogTitle>
        <DialogDescription>
          Pick a source, choose a chart type, and verify the live preview before applying.
        </DialogDescription>
      </DialogHeader>

      <div class="grid min-h-0 flex-1 grid-cols-1 overflow-y-auto lg:grid-cols-12 lg:overflow-hidden">
        <div class="min-w-0 space-y-5 border-b p-5 lg:col-span-5 lg:overflow-y-auto lg:border-r lg:border-b-0">
          <!-- Source -->
          <section class="space-y-3">
            <h3 class="text-sm font-medium">
              Source
            </h3>
            <div class="grid grid-cols-3 gap-2">
              <button
                type="button"
                class="flex items-center justify-center gap-2 rounded-md border px-3 py-2 text-xs font-medium transition-colors"
                :class="draft.source.kind === 'internal_table'
                  ? 'border-primary bg-primary/10 text-primary-text'
                  : 'border-border bg-background text-muted-foreground hover:bg-accent hover:text-foreground'"
                @click="setSourceKind('internal_table')"
              >
                <Table2 class="size-4" /> Internal Table
              </button>
              <button
                v-if="auth.editor"
                type="button"
                class="flex items-center justify-center gap-2 rounded-md border px-3 py-2 text-xs font-medium transition-colors"
                :class="draft.source.kind === 'database'
                  ? 'border-primary bg-primary/10 text-primary-text'
                  : 'border-border bg-background text-muted-foreground hover:bg-accent hover:text-foreground'"
                @click="setSourceKind('database')"
              >
                <Database class="size-4" /> Database
              </button>
              <button
                type="button"
                class="flex items-center justify-center gap-2 rounded-md border px-2 py-2 text-xs font-medium disabled:opacity-50"
                :class="isKv ? 'border-primary bg-primary/10 text-primary-text' : 'text-muted-foreground hover:bg-accent'"
                :disabled="!acceptsKv(draft.chart.kind)"
                :title="!acceptsKv(draft.chart.kind) ? 'Choose Single value, Gauge or Table first' : undefined"
                :aria-pressed="isKv"
                @click="setSourceKind('kv_store')"
              >
                <KeyRound class="size-4" /> KV Store
              </button>
            </div>

            <div
              v-if="draft.source.kind === 'internal_table'"
              class="space-y-1.5"
            >
              <Label>Table</Label>
              <TablePicker
                :model-value="draft.source.table_id || undefined"
                label="Table"
                :options="tableOptions"
                :disabled="!tables"
                :placeholder="tables ? 'Select a table' : tablesError ? 'Tables unavailable' : 'Loading tables…'"
                @update:model-value="void selectTable($event)"
              />
              <div
                v-if="tablesError || schemaError"
                role="alert"
                class="flex items-center gap-2 text-xs text-destructive"
              >
                <span class="min-w-0 flex-1 break-words">{{ tablesError ? `Could not load tables: ${tablesError}` : `Could not load columns: ${schemaError}` }}</span>
                <Button
                  size="sm"
                  variant="outline"
                  @click="void (tablesError ? loadTables() : loadTableSchema(draft.source.table_id))"
                >
                  Retry
                </Button>
              </div>
              <p
                v-else-if="tables && !tables.length"
                class="text-xs text-muted-foreground"
              >
                No Internal Tables yet.
              </p>
            </div>

            <div
              v-else-if="draft.source.kind === 'kv_store'"
              class="space-y-3"
            >
              <p class="text-xs text-muted-foreground">
                Current value · Not filtered by time. Manual and triggered runs share these keys.
                Single value shows the last value written to the key. All readers see the panel title. Keep secrets in Credentials.
              </p>
              <div
                v-for="(_, i) in draft.source.selections"
                :key="i"
                class="space-y-2 border-l-2 border-primary/40 pl-3"
              >
                <DashboardKvSelection
                  v-model="draft.source.selections[i]"
                  :reading="previewResult?.kv?.[i]"
                />
                <div
                  v-if="draft.source.selections.length > 1"
                  class="flex gap-2"
                >
                  <Button
                    size="sm"
                    variant="outline"
                    aria-label="Move key up"
                    :disabled="!i"
                    @click="moveSelection(i, -1)"
                  >
                    <ArrowUp />
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"
                    aria-label="Move key down"
                    :disabled="i === draft.source.selections.length - 1"
                    @click="moveSelection(i, 1)"
                  >
                    <ArrowDown />
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    @click="draft.source.selections.splice(i, 1)"
                  >
                    Remove
                  </Button>
                </div>
              </div>
              <Button
                v-if="draft.chart.kind === 'table'"
                size="sm"
                variant="outline"
                :disabled="draft.source.selections.length >= 50"
                @click="draft.source.selections.push({ key: '' })"
              >
                Add key
              </Button>
            </div>
            <div
              v-else
              class="space-y-2.5"
            >
              <div class="space-y-1">
                <div class="flex items-center justify-between">
                  <Label>Database credential</Label>
                  <Button
                    v-if="draft.source.credential_id"
                    size="sm"
                    variant="ghost"
                    class="h-6 gap-1 px-1.5 text-xs"
                    :disabled="catalogLoading"
                    @click="void browseDbSchemas(draft.source.credential_id)"
                  >
                    <RefreshCw
                      class="size-3"
                      :class="catalogLoading ? 'animate-spin' : ''"
                    />
                    Refresh
                  </Button>
                </div>
                <SimpleSelect
                  :model-value="draft.source.credential_id"
                  :options="credentialOptions"
                  placeholder="Select a credential"
                  @update:model-value="draft.source.credential_id = $event ?? ''; void browseDbSchemas($event ?? '')"
                />
                <p class="text-xs text-muted-foreground">
                  Use a read-only database user for dashboard queries.
                </p>
              </div>
              <div class="grid grid-cols-2 gap-2">
                <div class="space-y-1">
                  <Label class="flex items-center gap-1.5">
                    Schema
                    <Loader2
                      v-if="catalogLoading"
                      class="size-3 animate-spin text-muted-foreground"
                    />
                  </Label>
                  <SimpleSelect
                    v-if="schemaOptions.length"
                    :model-value="draft.source.schema"
                    :options="schemaOptions"
                    placeholder="Select schema"
                    @update:model-value="draft.source.schema = $event ?? ''; void browseDbTables(draft.source.credential_id, $event ?? '')"
                  />
                  <Input
                    v-else
                    v-model="draft.source.schema"
                    placeholder="public"
                    @blur="void browseDbTables(draft.source.credential_id, draft.source.schema)"
                  />
                </div>
                <div class="space-y-1">
                  <Label>Table</Label>
                  <SimpleSelect
                    v-if="dbTableOptions.length"
                    :model-value="draft.source.table"
                    :options="dbTableOptions"
                    placeholder="Select table"
                    @update:model-value="draft.source.table = $event ?? ''; void browseDbColumns(draft.source.credential_id, draft.source.schema, $event ?? '')"
                  />
                  <Input
                    v-else
                    v-model="draft.source.table"
                    placeholder="orders"
                    @blur="void browseDbColumns(draft.source.credential_id, draft.source.schema, draft.source.table)"
                  />
                </div>
              </div>
              <p
                v-if="catalogError"
                class="text-xs text-destructive"
              >
                {{ catalogError }}
              </p>
              <div class="space-y-1">
                <Label>Source time zone</Label>
                <SimpleSelect
                  :model-value="draft.source.time_zone ?? ''"
                  :options="timeZoneOptions"
                  @update:model-value="draft.source.time_zone = $event || undefined"
                />
              </div>
            </div>
          </section>

          <!-- Chart type -->
          <section class="space-y-3 border-t pt-4">
            <h3 class="text-sm font-medium">
              Chart type
            </h3>
            <div class="grid grid-cols-3 gap-2">
              <button
                v-for="item in chartTypes"
                :key="item.kind"
                type="button"
                class="flex flex-col items-center justify-center gap-1.5 rounded-md border px-2 py-2.5 text-xs font-medium transition-colors"
                :class="draft.chart.kind === item.kind
                  ? 'border-primary bg-primary/10 text-primary-text'
                  : 'border-border bg-background text-muted-foreground hover:bg-accent hover:text-foreground'"
                :aria-pressed="draft.chart.kind === item.kind"
                :disabled="isKv && !acceptsKv(item.kind)"
                :title="isKv && !acceptsKv(item.kind) ? 'KV Store provides current readings only' : undefined"
                @click="setChartKind(item.kind)"
              >
                <component
                  :is="item.icon"
                  class="size-5 shrink-0"
                />
                <span>{{ item.label }}</span>
              </button>
            </div>

            <div
              v-if="draft.chart.kind === 'gauge'"
              class="grid grid-cols-2 gap-2"
            >
              <Label>Minimum
                <Input
                  v-model.number="draft.chart.min"
                  type="number"
                  step="any"
                />
              </Label>
              <Label>Maximum
                <Input
                  v-model.number="draft.chart.max"
                  type="number"
                  step="any"
                />
              </Label>
            </div>
            <div
              v-else-if="draft.chart.kind === 'bar'"
              class="flex flex-wrap items-center gap-2 text-xs"
            >
              <div class="inline-flex overflow-hidden rounded-md border">
                <button
                  type="button"
                  class="flex items-center gap-1 px-2.5 py-1.5 transition-colors"
                  :class="!draft.chart.horizontal ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground hover:bg-muted/50'"
                  @click="draft.chart.horizontal = false"
                >
                  <AlignStartVertical class="size-3.5" /> Vertical
                </button>
                <button
                  type="button"
                  class="flex items-center gap-1 border-l px-2.5 py-1.5 transition-colors"
                  :class="draft.chart.horizontal ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground hover:bg-muted/50'"
                  @click="draft.chart.horizontal = true"
                >
                  <AlignEndHorizontal class="size-3.5" /> Horizontal
                </button>
              </div>
              <div class="inline-flex overflow-hidden rounded-md border">
                <button
                  type="button"
                  class="flex items-center gap-1 px-2.5 py-1.5 transition-colors"
                  :class="draft.chart.mode === 'grouped' ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground hover:bg-muted/50'"
                  @click="draft.chart.mode = 'grouped'"
                >
                  <LayoutGrid class="size-3.5" /> Grouped
                </button>
                <button
                  type="button"
                  class="flex items-center gap-1 border-l px-2.5 py-1.5 transition-colors"
                  :class="draft.chart.mode === 'stacked' ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground hover:bg-muted/50'"
                  @click="draft.chart.mode = 'stacked'"
                >
                  <Layers class="size-3.5" /> Stacked
                </button>
              </div>
            </div>

            <div
              v-else-if="draft.chart.kind === 'line' || draft.chart.kind === 'area'"
              class="flex flex-wrap gap-4 text-xs"
            >
              <label class="flex items-center gap-1.5">
                <input
                  v-model="draft.chart.show_points"
                  type="checkbox"
                > Show points
              </label>
              <label class="flex items-center gap-1.5">
                <input
                  v-model="draft.chart.connect_gaps"
                  type="checkbox"
                > Connect gaps
              </label>
            </div>

            <div
              v-else-if="draft.chart.kind === 'pie'"
              class="inline-flex overflow-hidden rounded-md border text-xs"
            >
              <button
                type="button"
                class="flex items-center gap-1.5 px-2.5 py-1.5 transition-colors"
                :class="!draft.chart.donut ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground hover:bg-muted/50'"
                @click="draft.chart.donut = false"
              >
                <Circle class="size-3.5" /> Pie
              </button>
              <button
                type="button"
                class="flex items-center gap-1.5 border-l px-2.5 py-1.5 transition-colors"
                :class="draft.chart.donut ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground hover:bg-muted/50'"
                @click="draft.chart.donut = true"
              >
                <Donut class="size-3.5" /> Donut
              </button>
            </div>

            <div
              v-else-if="draft.chart.kind === 'table' && !isKv"
              class="flex flex-wrap items-center gap-2 text-xs"
            >
              <Label>Rows per page</Label>
              <Input
                v-model.number="draft.chart.page_size"
                type="number"
                min="1"
                max="100"
                class="w-24"
              />
            </div>
          </section>

          <!-- Data -->
          <section
            v-if="!isKv"
            class="space-y-3 border-t pt-4"
          >
            <div class="flex items-center justify-between gap-2">
              <h3 class="text-sm font-medium">
                Data
              </h3>
              <div
                v-if="draft.chart.kind === 'table'"
                class="inline-flex overflow-hidden rounded-md border text-xs"
              >
                <button
                  type="button"
                  class="px-2.5 py-1 transition-colors"
                  :class="draft.query.measures.length === 0 ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground hover:bg-muted/50'"
                  @click="setTableMode('rows')"
                >
                  Rows
                </button>
                <button
                  type="button"
                  class="border-l px-2.5 py-1 transition-colors"
                  :class="draft.query.measures.length > 0 ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground hover:bg-muted/50'"
                  @click="setTableMode('grouped')"
                >
                  Grouped
                </button>
              </div>
            </div>

            <template v-if="draft.chart.kind !== 'table' || draft.query.measures.length > 0">
              <div
                v-if="!scalar"
                class="space-y-2"
              >
                <div class="flex items-center justify-between">
                  <Label>{{ hierarchy ? 'Levels (parent to child)' : draft.chart.kind === 'table' ? 'Group by columns' : 'Dimension' }}</Label>
                  <Button
                    v-if="(draft.chart.kind === 'table' || hierarchy) && draft.query.dimensions.length < 3"
                    size="sm"
                    variant="outline"
                    class="h-7 gap-1 px-2 text-xs"
                    @click="addDimension"
                  >
                    <Plus class="size-3.5" /> Add column
                  </Button>
                </div>
                <div
                  v-for="(dim, di) in displayDimensions"
                  :key="di"
                  class="space-y-1.5"
                >
                  <div class="flex flex-wrap items-center gap-2">
                    <Input
                      v-if="dim.kind === 'expression'"
                      :model-value="dim.label ?? ''"
                      aria-label="Group name"
                      placeholder="Group name (optional)"
                      maxlength="120"
                      class="min-w-0 flex-1"
                      @update:model-value="updateDimension(di, { label: String($event) || undefined })"
                    />
                    <SimpleSelect
                      v-else-if="allColumnOptions.length"
                      :model-value="dim.column"
                      class="min-w-0 flex-1"
                      :options="timeSeries || dim.kind === 'time_bucket' ? temporalColumns : dimensionColumns"
                      placeholder="Select column"
                      @update:model-value="updateDimension(di, { column: $event ?? '' })"
                    />
                    <Input
                      v-else
                      :model-value="dim.column"
                      placeholder="Column name"
                      class="min-w-0 flex-1"
                      @update:model-value="updateDimension(di, { column: String($event) })"
                    />
                    <SimpleSelect
                      v-if="!timeSeries"
                      :model-value="dim.kind"
                      aria-label="Group by"
                      class="w-36 shrink-0"
                      :options="dimensionKinds"
                      @update:model-value="setDimensionKind(di, dim, $event as Dimension['kind'])"
                    />
                    <Button
                      v-if="(draft.chart.kind === 'table' && draft.query.dimensions.length > 0) || (hierarchy && draft.query.dimensions.length > 1)"
                      size="icon"
                      variant="ghost"
                      class="size-7 shrink-0"
                      aria-label="Remove group column"
                      @click="removeDimension(di)"
                    >
                      <Trash2 class="size-3.5" />
                    </Button>
                  </div>
                  <div
                    v-if="!timeSeries && datePartOptions(dim).length"
                    class="flex flex-wrap gap-1"
                    role="group"
                    aria-label="Group dates by"
                  >
                    <Button
                      v-for="part in datePartOptions(dim)"
                      :key="part.value"
                      type="button"
                      size="sm"
                      class="h-7 px-2 text-xs"
                      :variant="part.active ? 'secondary' : 'outline'"
                      :aria-pressed="part.active"
                      @click="chooseDatePart(di, dim, part.value)"
                    >
                      {{ part.label }}
                    </Button>
                  </div>
                  <template v-if="dim.kind === 'expression'">
                    <ExpressionEditor
                      :model-value="dim.expression ?? ''"
                      label="Group expression"
                      grouping
                      @update:model-value="setExpression(di, $event)"
                    />
                    <p
                      v-if="expressionIssue(dim)"
                      role="status"
                      class="text-xs text-destructive"
                    >
                      {{ expressionIssue(dim) }}
                    </p>
                  </template>
                  <div
                    v-if="dim.kind === 'category' && (isJsonColumn(dim.column) || dim.json_path)"
                    class="space-y-1.5 pl-1"
                  >
                    <div class="flex items-center gap-2">
                      <Braces class="size-3.5 shrink-0 text-muted-foreground" />
                      <Input
                        :model-value="dim.json_path ?? ''"
                        placeholder="JSON path, e.g. customer.tier or ->'customer'->>'tier'"
                        class="h-8 min-w-0 flex-1 font-mono text-xs"
                        @update:model-value="updateDimension(di, { json_path: String($event) })"
                      />
                    </div>
                    <div
                      v-if="suggestedJsonPaths(dim.column).length"
                      class="flex flex-wrap gap-1 pl-5"
                    >
                      <button
                        v-for="s in suggestedJsonPaths(dim.column)"
                        :key="s.path"
                        type="button"
                        class="rounded border px-1.5 py-0.5 font-mono text-[10px] transition-colors"
                        :class="dim.json_path === s.path ? 'border-primary bg-primary/10 text-primary-text' : 'bg-background text-muted-foreground hover:border-foreground/30 hover:text-foreground'"
                        :title="`Sample: ${s.sample}`"
                        @click="updateDimension(di, { json_path: s.path })"
                      >
                        {{ s.path }}
                      </button>
                    </div>
                  </div>
                </div>
                <div
                  v-if="timeSeries || draft.query.dimensions.some((d) => d.kind === 'time_bucket')"
                  class="flex items-center gap-2"
                >
                  <Label class="text-xs">Bucket</Label>
                  <SimpleSelect
                    v-model="draft.query.bucket"
                    class="w-36"
                    :options="BUCKET_OPTIONS"
                  />
                </div>
              </div>

              <div
                v-if="(draft.chart.kind === 'bar' || timeSeries) && draft.query.measures.length === 1"
                class="space-y-1"
              >
                <Label>Split into series</Label>
                <SimpleSelect
                  v-if="allColumnOptions.length"
                  :model-value="draft.query.split_by ?? ''"
                  :options="[{ value: '', label: 'None' }, ...groupableColumns]"
                  @update:model-value="draft.query.split_by = $event || undefined"
                />
                <Input
                  v-else
                  v-model="draft.query.split_by"
                  placeholder="Column name (optional)"
                />
              </div>

              <div class="space-y-2">
                <div class="flex items-center justify-between">
                  <Label>Measures{{ comparison ? ` (${minMeasures}–5)` : '' }}</Label>
                  <Button
                    v-if="multipleMeasures && draft.query.measures.length < 5"
                    size="sm"
                    variant="outline"
                    class="h-7 gap-1 px-2 text-xs"
                    @click="addMeasure"
                  >
                    <Plus class="size-3.5" /> Add measure
                  </Button>
                </div>
                <div
                  v-for="(m, idx) in draft.query.measures"
                  :key="idx"
                  class="space-y-1.5"
                >
                  <div class="flex flex-wrap items-center gap-2">
                    <SimpleSelect
                      :model-value="m.op"
                      class="w-36 shrink-0"
                      aria-label="Measure"
                      :options="measureOptions"
                      @update:model-value="op => {
                        const selected = measureOptions.find(o => o.value === op)
                        if (selected) updateMeasure(idx, { op: selected.value })
                      }"
                    />
                    <template v-if="MEASURE_OPS.find((o) => o.value === m.op)?.needsColumn">
                      <SimpleSelect
                        v-if="allColumnOptions.length"
                        :model-value="m.column ?? ''"
                        class="min-w-0 flex-1"
                        aria-label="Measure column"
                        :options="MEASURE_OPS.find((o) => o.value === m.op)?.needsNumeric ? numericColumns : allColumnOptions"
                        placeholder="Column"
                        @update:model-value="updateMeasure(idx, { column: $event ?? '' })"
                      />
                      <Input
                        v-else
                        :model-value="m.column ?? ''"
                        placeholder="Column"
                        class="min-w-0 flex-1"
                        @update:model-value="updateMeasure(idx, { column: String($event) })"
                      />
                    </template>
                    <Button
                      v-if="draft.query.measures.length > minMeasures || draft.chart.kind === 'table'"
                      size="icon"
                      variant="ghost"
                      class="size-7 shrink-0"
                      aria-label="Remove measure"
                      @click="removeMeasure(idx)"
                    >
                      <Trash2 class="size-3.5" />
                    </Button>
                  </div>
                  <div
                    v-if="m.op === 'last'"
                    class="space-y-2"
                  >
                    <p class="text-xs text-muted-foreground">
                      Show the value from the last matching row, even when that value is null.
                      The greatest order value comes last.
                    </p>
                    <div class="grid grid-cols-2 gap-2">
                      <div
                        v-for="(label, index) in ['Order by', 'Tie-breaker']"
                        :key="label"
                        class="min-w-0 space-y-1"
                      >
                        <Label class="text-xs">{{ label }}</Label>
                        <SimpleSelect
                          v-if="groupableColumns.length"
                          :aria-label="label"
                          :disabled="index === 1 && !draft.query.sort[0]"
                          :model-value="draft.query.sort[index]?.field ?? ''"
                          :options="[
                            { value: '', label: index === 0 ? lastDefault : 'None' },
                            ...groupableColumns.filter(c => !index || c.value !== draft.query.sort[0]?.field),
                          ]"
                          @update:model-value="setLastOrder(index, $event)"
                        />
                        <Input
                          v-else
                          :aria-label="label"
                          :placeholder="index === 0 ? lastDefault : 'Optional'"
                          :disabled="index === 1 && !draft.query.sort[0]"
                          :model-value="draft.query.sort[index]?.field ?? ''"
                          @update:model-value="setLastOrder(index, String($event))"
                        />
                      </div>
                    </div>
                  </div>
                  <div
                    v-if="MEASURE_OPS.find((o) => o.value === m.op)?.needsColumn && (isJsonColumn(m.column) || m.json_path)"
                    class="space-y-1.5 pl-1"
                  >
                    <div class="flex items-center gap-2">
                      <Braces class="size-3.5 shrink-0 text-muted-foreground" />
                      <Input
                        :model-value="m.json_path ?? ''"
                        placeholder="JSON path, e.g. items[0].price or ->'total'->>'amount'"
                        class="h-8 min-w-0 flex-1 font-mono text-xs"
                        @update:model-value="updateMeasure(idx, { json_path: String($event) })"
                      />
                    </div>
                    <div
                      v-if="suggestedJsonPaths(m.column).length"
                      class="flex flex-wrap gap-1 pl-5"
                    >
                      <button
                        v-for="s in suggestedJsonPaths(m.column)"
                        :key="s.path"
                        type="button"
                        class="rounded border px-1.5 py-0.5 font-mono text-[10px] transition-colors"
                        :class="m.json_path === s.path ? 'border-primary bg-primary/10 text-primary-text' : 'bg-background text-muted-foreground hover:border-foreground/30 hover:text-foreground'"
                        :title="`Sample: ${s.sample}`"
                        @click="updateMeasure(idx, { json_path: s.path })"
                      >
                        {{ s.path }}
                      </button>
                    </div>
                  </div>
                  <div
                    v-if="draft.chart.kind === 'stat'"
                    class="space-y-1"
                  >
                    <Label
                      :for="`measure-label-${idx}`"
                      class="text-xs"
                    >Measure label</Label>
                    <Input
                      :id="`measure-label-${idx}`"
                      :model-value="m.label ?? ''"
                      placeholder="Automatic"
                      @update:model-value="updateMeasure(idx, { label: String($event).trim() ? String($event) : undefined })"
                    />
                  </div>
                </div>
              </div>
            </template>
            <div
              v-else
              class="space-y-3"
            >
              <div class="flex items-center justify-between gap-2">
                <div class="flex items-center gap-2">
                  <Label>Columns ({{ rowTableItems.length }})</Label>
                  <span
                    v-if="rowTableItems.length > 1"
                    class="text-[11px] text-muted-foreground"
                  >
                    Drag or use ↑ ↓
                  </span>
                </div>
                <div
                  v-if="columns.length || rowTableItems.length"
                  class="flex items-center gap-1"
                >
                  <Button
                    v-if="columns.length"
                    size="sm"
                    variant="ghost"
                    class="h-6 px-1.5 text-xs"
                    @click="selectAllRowColumns"
                  >
                    Select all
                  </Button>
                  <Button
                    v-if="rowTableItems.length"
                    size="sm"
                    variant="ghost"
                    class="h-6 px-1.5 text-xs"
                    @click="clearRowColumns"
                  >
                    Clear
                  </Button>
                </div>
              </div>

              <!-- Unified ordered list of regular and extracted JSON columns -->
              <div
                v-if="rowTableItems.length"
                class="space-y-1 rounded-md border bg-muted/20 p-2"
              >
                <div
                  v-for="(item, ci) in rowTableItems"
                  :key="item.kind === 'regular' ? `r-${item.column}` : `j-${item.spec.column}-${item.spec.path}-${ci}`"
                  :draggable="editingRowIndex !== ci"
                  class="rounded border bg-background px-2 py-1.5 text-xs transition-colors"
                  :class="[
                    dragColIndex === ci ? 'opacity-50' : '',
                    dragOverColIndex === ci ? 'border-primary ring-1 ring-primary/40' : 'border-transparent',
                  ]"
                  @dragstart="onColDragStart(ci, $event)"
                  @dragover.prevent="onColDragOver(ci)"
                  @dragleave="dragOverColIndex === ci && (dragOverColIndex = null)"
                  @drop.prevent="onColDrop(ci)"
                  @dragend="onColDragEnd"
                >
                  <!-- Inline JSON column editor -->
                  <div
                    v-if="item.kind === 'json' && editingRowIndex === ci"
                    class="space-y-1.5"
                  >
                    <div class="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                      <Input
                        v-model="editJsonPath"
                        placeholder="JSON path"
                        class="h-7 font-mono text-xs"
                        @keydown.enter.prevent="saveEditRowItem(ci)"
                        @keydown.esc.prevent="cancelEditRowItem"
                      />
                      <Input
                        v-model="editJsonLabel"
                        placeholder="Label (optional)"
                        class="h-7 text-xs"
                        @keydown.enter.prevent="saveEditRowItem(ci)"
                        @keydown.esc.prevent="cancelEditRowItem"
                      />
                    </div>
                    <div class="flex items-center justify-end gap-1">
                      <Button
                        size="sm"
                        variant="ghost"
                        class="h-6 px-2 text-xs"
                        @click="cancelEditRowItem"
                      >
                        Cancel
                      </Button>
                      <Button
                        size="sm"
                        class="h-6 px-2 text-xs"
                        :disabled="!editJsonPath.trim()"
                        @click="saveEditRowItem(ci)"
                      >
                        Save
                      </Button>
                    </div>
                  </div>

                  <!-- Normal column row -->
                  <div
                    v-else
                    class="flex items-center justify-between gap-1.5"
                  >
                    <GripVertical
                      class="size-3.5 shrink-0 cursor-grab text-muted-foreground/70 active:cursor-grabbing"
                      aria-hidden="true"
                    />
                    <div class="min-w-0 flex-1 truncate">
                      <template v-if="item.kind === 'regular'">
                        <span class="font-medium">{{ columnLabel(item.column) }}</span>
                      </template>
                      <template v-else>
                        <span class="mr-1.5 inline-flex items-center rounded bg-muted px-1 py-0.5 font-mono text-[10px] font-medium text-muted-foreground">JSON</span>
                        <span class="font-medium">{{ item.spec.label || `${columnLabel(item.spec.column)} ->> '${item.spec.path}'` }}</span>
                        <span
                          v-if="item.spec.label"
                          class="ml-1.5 font-mono text-[11px] text-muted-foreground"
                        >
                          {{ columnLabel(item.spec.column) }} -&gt;&gt; '{{ item.spec.path }}'
                        </span>
                      </template>
                    </div>
                    <div class="flex shrink-0 items-center gap-0.5">
                      <Button
                        v-if="item.kind === 'json'"
                        size="icon"
                        variant="ghost"
                        class="size-6"
                        aria-label="Edit JSON column"
                        title="Edit path or label"
                        @click="startEditRowItem(ci)"
                      >
                        <Pencil class="size-3" />
                      </Button>
                      <Button
                        size="icon"
                        variant="ghost"
                        class="size-6"
                        :disabled="ci === 0"
                        aria-label="Move column up"
                        @click="moveRowItem(ci, -1)"
                      >
                        <ArrowUp class="size-3" />
                      </Button>
                      <Button
                        size="icon"
                        variant="ghost"
                        class="size-6"
                        :disabled="ci === rowTableItems.length - 1"
                        aria-label="Move column down"
                        @click="moveRowItem(ci, 1)"
                      >
                        <ArrowDown class="size-3" />
                      </Button>
                      <Button
                        size="icon"
                        variant="ghost"
                        class="size-6 text-destructive"
                        aria-label="Remove column"
                        @click="removeRowItem(ci)"
                      >
                        <Trash2 class="size-3" />
                      </Button>
                    </div>
                  </div>
                </div>
              </div>
              <div
                v-else
                class="rounded-md border border-dashed px-3 py-3 text-center text-xs text-muted-foreground"
              >
                No columns selected — click any column chip below or add a JSON column.
              </div>

              <!-- Quick-add toggle chips for loaded schema -->
              <div
                v-if="columns.length"
                class="flex flex-wrap gap-1.5"
              >
                <Button
                  v-for="col in columns"
                  :key="col.id"
                  size="sm"
                  class="h-7 gap-1 px-2 text-xs"
                  :variant="draft.query.columns.includes(col.id) ? 'default' : 'outline'"
                  @click="toggleRowColumn(col.id)"
                >
                  <Braces
                    v-if="col.kind === 'json'"
                    class="size-3 opacity-75"
                  />
                  {{ col.name }}
                </Button>
              </div>

              <!-- Add column by name fallback (always handy for DB sources) -->
              <div class="flex items-center gap-2">
                <Input
                  v-model="manualColumnName"
                  placeholder="Add column by name"
                  class="h-8 min-w-0 flex-1 text-xs"
                  @keydown.enter.prevent="addManualRowColumn"
                />
                <Button
                  size="sm"
                  variant="outline"
                  class="h-8 shrink-0 gap-1 px-2 text-xs"
                  :disabled="!manualColumnName.trim()"
                  @click="addManualRowColumn"
                >
                  <Plus class="size-3.5" /> Add
                </Button>
              </div>

              <!-- Extract scalar values from JSON columns -->
              <div class="space-y-2.5 rounded-md border bg-muted/15 p-3">
                <div class="flex items-center justify-between gap-2">
                  <div class="flex items-center gap-1.5 text-xs font-medium">
                    <Braces class="size-3.5 text-muted-foreground" />
                    Add JSON column
                  </div>
                  <code class="text-[11px] text-muted-foreground">-&gt;&gt;</code>
                </div>

                <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <div class="space-y-1">
                    <Label class="text-[11px] text-muted-foreground">Source column</Label>
                    <SimpleSelect
                      v-if="jsonSourceOptions.length"
                      :model-value="activeJsonColumn"
                      :options="jsonSourceOptions"
                      placeholder="Select JSON column"
                      @update:model-value="newJsonColumn = $event ?? ''"
                    />
                    <Input
                      v-else
                      v-model="newJsonColumn"
                      placeholder="JSON column name"
                      class="h-8 text-xs"
                    />
                  </div>
                  <div class="space-y-1">
                    <Label class="text-[11px] text-muted-foreground">Column label (optional)</Label>
                    <Input
                      v-model="newJsonLabel"
                      placeholder="e.g. Customer"
                      class="h-8 text-xs"
                      @keydown.enter.prevent="addJsonColumn()"
                    />
                  </div>
                </div>

                <div class="space-y-1">
                  <Label class="text-[11px] text-muted-foreground">JSON path</Label>
                  <Input
                    v-model="newJsonPath"
                    placeholder="customer.name, items[0].price, ->'a'->>'b', {a,b}"
                    class="h-8 w-full font-mono text-xs"
                    @keydown.enter.prevent="addJsonColumn()"
                  />
                </div>

                <!-- One-click discovered path chips from sample rows -->
                <div
                  v-if="suggestedJsonPaths(activeJsonColumn).length"
                  class="space-y-1"
                >
                  <p class="text-[11px] text-muted-foreground">
                    Detected fields (click to add):
                  </p>
                  <div class="flex flex-wrap gap-1">
                    <button
                      v-for="s in suggestedJsonPaths(activeJsonColumn)"
                      :key="s.path"
                      type="button"
                      class="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-mono text-[11px] transition-colors"
                      :class="isJsonPathAdded(activeJsonColumn, s.path)
                        ? 'border-primary/40 bg-primary/10 text-primary-text'
                        : 'bg-background text-foreground hover:border-primary hover:bg-accent'"
                      :title="`Sample: ${s.sample}`"
                      @click="addJsonColumn(s.path)"
                    >
                      <Check
                        v-if="isJsonPathAdded(activeJsonColumn, s.path)"
                        class="size-3"
                      />
                      <Plus
                        v-else
                        class="size-3 opacity-60"
                      />
                      {{ s.path }}
                    </button>
                  </div>
                </div>

                <div class="flex flex-wrap items-center justify-between gap-2 pt-0.5">
                  <p class="text-[11px] text-muted-foreground">
                    Drag rows above or use ↑ / ↓ to reorder.
                  </p>
                  <Button
                    size="sm"
                    variant="secondary"
                    class="h-8 shrink-0 gap-1 px-3 text-xs"
                    :disabled="!activeJsonColumn || !newJsonPath.trim()"
                    @click="addJsonColumn()"
                  >
                    <Plus class="size-3.5" /> Add JSON column
                  </Button>
                </div>
              </div>
            </div>

            <div
              v-if="!scalar && !hierarchy && !comparison && draft.chart.kind !== 'funnel'"
              class="grid grid-cols-2 gap-2 pt-1"
            >
              <div class="space-y-1">
                <Label class="text-xs">Sort by</Label>
                <SimpleSelect
                  :model-value="draft.query.sort[0]?.field ?? ''"
                  :options="sortFieldOptions"
                  @update:model-value="setSort($event)"
                />
              </div>
              <div
                v-if="draft.query.sort[0]"
                class="space-y-1"
              >
                <Label class="text-xs">Direction</Label>
                <SimpleSelect
                  :model-value="draft.query.sort[0].direction"
                  :options="[{ value: 'desc', label: 'Descending' }, { value: 'asc', label: 'Ascending' }]"
                  @update:model-value="setSort(draft.query.sort[0]?.field, ($event as SortDirection) || 'desc')"
                />
              </div>
            </div>
          </section>

          <!-- Filters -->
          <section
            v-if="!isKv"
            class="space-y-2 border-t pt-4"
          >
            <FilterBuilder
              v-model="filterModel"
              title="Filters"
              :fields="allColumnOptions"
              :operators="filterOperators"
              :limits="{ conditions: 64, groups: 16, depth: 4 }"
              empty-text="No filters applied."
            >
              <template #operands="{ condition, label, update }">
                <div
                  v-if="condition.operator === 'range'"
                  class="grid grid-cols-2 gap-2"
                >
                  <Input
                    :type="operandInputType(condition.field)"
                    :aria-label="`${label} minimum`"
                    :model-value="rangeOperand(condition.operands, 'value')"
                    placeholder="From"
                    @update:model-value="update(updateRangeOperand(condition.operands, 'value', String($event)))"
                  />
                  <Input
                    :type="operandInputType(condition.field)"
                    :aria-label="`${label} maximum`"
                    :model-value="rangeOperand(condition.operands, 'upper')"
                    placeholder="To"
                    @update:model-value="update(updateRangeOperand(condition.operands, 'upper', String($event)))"
                  />
                </div>
                <Input
                  v-else-if="operandNeedsInput(condition.operator)"
                  :type="operandInputType(condition.field)"
                  :aria-label="`${label} value`"
                  :model-value="typeof condition.operands === 'string' || typeof condition.operands === 'number' ? String(condition.operands) : ''"
                  placeholder="Literal value"
                  @update:model-value="update(String($event))"
                />
              </template>
            </FilterBuilder>
          </section>

          <!-- Time column -->
          <section
            v-if="!isKv"
            class="space-y-2 border-t pt-4"
          >
            <h3 class="text-sm font-medium">
              Time column
            </h3>
            <SimpleSelect
              v-if="temporalColumns.length"
              :model-value="draft.query.time_column ?? ''"
              :options="timeColumnOptions"
              @update:model-value="draft.query.time_column = $event || undefined"
            />
            <Input
              v-else
              v-model="draft.query.time_column"
              placeholder="Column name (empty for unfiltered)"
            />
          </section>

          <!-- Display -->
          <DashboardStatRules
            v-if="draft.chart.kind === 'stat'"
            v-model="draft.display.stat"
            :kv="isKv"
          />
          <section class="space-y-2 border-t pt-4">
            <h3 class="text-sm font-medium">
              Display
            </h3>
            <div class="space-y-1">
              <Label>Title</Label>
              <Input v-model="draft.title" />
            </div>
            <div class="space-y-1">
              <Label>Description</Label>
              <Textarea
                v-model="draft.description"
                rows="2"
              />
            </div>
            <label class="flex items-center gap-2 text-sm">
              <input
                id="hide-panel-header"
                v-model="draft.hide_header"
                type="checkbox"
                @change="headerChoiceMade = true"
              > Hide panel header
            </label>
            <p class="text-xs text-muted-foreground">
              Hide the title, description and toolbar when viewing the dashboard.
            </p>
            <div class="grid grid-cols-2 gap-2">
              <div
                v-if="timeSeries || draft.chart.kind === 'bar'"
                class="space-y-1"
              >
                <Label>X-axis label</Label>
                <Input v-model="draft.display.x_axis_label" />
              </div>
              <div
                v-if="timeSeries || draft.chart.kind === 'bar'"
                class="space-y-1"
              >
                <Label>Y-axis label</Label>
                <Input v-model="draft.display.y_axis_label" />
              </div>
              <div class="space-y-1">
                <Label>Unit</Label>
                <Input
                  v-model="draft.display.unit"
                  placeholder="e.g. EUR, ms"
                />
              </div>
              <div class="space-y-1">
                <Label>Decimals</Label>
                <Input
                  :model-value="draft.display.decimals"
                  type="number"
                  min="0"
                  max="10"
                  @update:model-value="draft.display.decimals = $event === '' ? undefined : Number($event)"
                />
              </div>
            </div>
            <div class="grid grid-cols-2 gap-2">
              <div class="space-y-1">
                <Label>Width (columns)</Label>
                <SimpleSelect
                  :model-value="String(draft.width)"
                  :options="WIDTH_OPTIONS.map((w) => ({ value: String(w), label: `${w} / 12` }))"
                  aria-label="Width (columns)"
                  @update:model-value="draft.width = WIDTH_OPTIONS.find(w => String(w) === $event) ?? draft.width"
                />
              </div>
              <div class="space-y-1">
                <Label>Height preset</Label>
                <SimpleSelect
                  :model-value="draft.height"
                  :options="HEIGHT_OPTIONS.map((h) => ({ value: h.value, label: `${h.label} (${h.px}px)` }))"
                  aria-label="Height preset"
                  @update:model-value="setHeightPreset"
                />
              </div>
            </div>
            <div class="space-y-1">
              <Label for="dashboard-height">Custom height (80–1000 px, optional)</Label>
              <Input
                id="dashboard-height"
                type="number"
                :min="MIN_PANEL_HEIGHT_PX"
                :max="MAX_PANEL_HEIGHT_PX"
                :model-value="draft.height_px ?? ''"
                placeholder="Use preset height"
                @change="setCustomHeightPx"
              />
            </div>
            <label
              v-if="timeSeries || comparison || draft.chart.kind === 'bar' || draft.chart.kind === 'pie'"
              class="flex items-center gap-2 text-xs"
            >
              <input
                v-model="draft.display.show_legend"
                type="checkbox"
              > Show legend
            </label>
          </section>
        </div>

        <!-- Live preview -->
        <div class="flex min-h-0 min-w-0 flex-col bg-muted/20 p-5 lg:col-span-7">
          <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
            <div
              v-if="!draft.hide_header"
              class="min-w-0"
            >
              <h3 class="truncate text-sm font-semibold">
                {{ draft.title || 'Untitled panel' }}
              </h3>
              <p
                v-if="draft.description"
                class="truncate text-xs text-muted-foreground"
              >
                {{ draft.description }}
              </p>
            </div>
            <div class="flex items-center gap-2">
              <span
                v-if="previewResult"
                class="text-xs text-muted-foreground tabular-nums"
              >
                {{ previewResult.rows.length }} row{{ previewResult.rows.length === 1 ? '' : 's' }}
                <template v-if="previewResult.bucket"> · {{ previewResult.bucket }}</template>
                · {{ previewResult.time_zone }}
              </span>
              <Button
                size="sm"
                variant="outline"
                class="h-7 gap-1 px-2 text-xs"
                :disabled="previewLoading"
                @click="runPreview"
              >
                <RefreshCw
                  class="size-3.5"
                  :class="previewLoading ? 'animate-spin' : ''"
                />
                Preview
              </Button>
            </div>
          </div>

          <div class="min-h-80 flex-1 overflow-hidden rounded-lg border bg-card p-3">
            <div
              v-if="previewError"
              class="flex h-full items-center justify-center px-4 text-center text-sm text-destructive"
            >
              {{ previewError }}
            </div>
            <div
              v-else-if="!previewResult && previewLoading"
              class="flex h-full items-center justify-center gap-2 text-sm text-muted-foreground"
            >
              <Loader2 class="size-4 animate-spin" /> Loading preview…
            </div>
            <div
              v-else-if="!previewResult || !previewResult.rows.length"
              class="flex h-full items-center justify-center text-sm text-muted-foreground"
            >
              No data for this query and time range.
            </div>
            <DashboardTable
              v-else-if="draft.chart.kind === 'table'"
              :panel="draft"
              :result="previewResult"
              show-export
              :busy="previewLoading"
            />
            <DashboardChart
              v-else
              :panel="draft"
              :result="previewResult"
            />
          </div>
          <p
            v-if="previewResult?.notice"
            class="mt-2 text-xs text-muted-foreground"
          >
            {{ previewResult.notice }}
          </p>
        </div>
      </div>

      <DialogFooter class="shrink-0 border-t px-6 py-3">
        <Button
          variant="outline"
          @click="emit('update:open', false)"
        >
          Cancel
        </Button>
        <Button
          :disabled="(isKv || lastValue || !!draft.display.stat) && (!!previewError || previewLoading)"
          @click="submit"
        >
          Apply panel
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
