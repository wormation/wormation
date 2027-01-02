export type TimeRangePreset =
  | 'last_15m'
  | 'last_1h'
  | 'last_6h'
  | 'last_24h'
  | 'last_7d'
  | 'last_30d'
  | 'last_90d'
  | 'today'
  | 'this_week'
  | 'this_month'
  | 'this_year'

export type TimeRange =
  | { kind: TimeRangePreset }
  | { kind: 'custom'; start: string; end: string }

export type BucketSize = 'auto' | 'minute' | 'hour' | 'day' | 'week' | 'month'
export type PanelHeight = 'compact' | 'small' | 'medium' | 'large'
export type PanelWidth = 1 | 2 | 3 | 4 | 6 | 8 | 12
export type BarMode = 'grouped' | 'stacked'
export type MeasureOp = 'count_rows' | 'count_distinct' | 'sum' | 'avg' | 'min' | 'max' | 'last'
export type DimensionKind = 'category' | 'time_bucket' | 'expression'
export type SortDirection = 'asc' | 'desc'

export interface DashboardDefinition {
  version: number
  default_range: TimeRange
  time_zone?: string
  panels: DashboardPanel[]
}

export type DashboardPanel = Panel | RichTextPanel

interface PanelLayout {
  id: string
  title: string
  description: string
  hide_header?: boolean
  row_id?: string
  width: PanelWidth
  height: PanelHeight
  height_px?: number
}

export interface RichTextPanel extends PanelLayout {
  kind: 'rich_text'
  text: string
}

/** Data panels keep the original wire format, with the type on chart.kind. */
export interface Panel extends PanelLayout {
  kind?: never
  source: PanelSource
  chart: ChartConfig
  query: PanelQuery
  display: DisplayOptions
}

export type PanelSource =
  | { kind: 'kv_store'; selections: KvSelection[] }
  | { kind: 'internal_table'; table_id: string }
  | { kind: 'database'; credential_id: string; schema: string; table: string; time_zone?: string }

export type ChartConfig =
  | { kind: 'bar'; horizontal: boolean; mode: BarMode }
  | { kind: 'line' | 'area'; show_points: boolean; connect_gaps: boolean }
  | { kind: 'stat' }
  | { kind: 'gauge'; min: number; max: number }
  | { kind: 'tree' | 'treemap' | 'funnel' | 'parallel' | 'radar' }
  | { kind: 'pie'; donut: boolean }
  | { kind: 'table'; page_size: number }

export interface KvSelection {
  key: string
  path?: string
  length?: boolean
}

export interface KvReading {
  state: 'present' | 'null' | 'missing' | 'property_missing' | 'type_mismatch'
  source_kind?: string
  kind: string
  updated_at: string | null
  expires_at: string | null
}

export interface StatLabel {
  label: string
  color?: 'green' | 'orange' | 'red' | 'grey'
}

export interface StatOptions {
  mappings: { value: string | number | boolean; show: StatLabel }[]
  thresholds: { from: number; show: StatLabel }[]
  base?: StatLabel
  null?: StatLabel
  missing?: StatLabel
  property_missing?: StatLabel
  date_format?: 'iso' | 'localized' | 'relative'
  stale_seconds?: number
}

export interface DisplayOptions {
  stat?: StatOptions
  x_axis_label: string
  y_axis_label: string
  unit: string
  decimals?: number
  show_legend: boolean
}

export interface JsonColumnSpec {
  column: string
  path: string
  label?: string
  position?: number
}

export type RowTableItem =
  | { kind: 'regular'; column: string }
  | { kind: 'json'; spec: JsonColumnSpec }

/** Merge regular and extracted JSON columns into their exact displayed column order. */
export function mergedRowTableItems(query: Pick<PanelQuery, 'columns' | 'json_columns'>): RowTableItem[] {
  const merged: RowTableItem[] = query.columns.map((column) => ({ kind: 'regular', column }))
  const indexed = (query.json_columns ?? [])
    .map((spec, index) => ({ spec, index, pos: spec.position ?? Number.MAX_SAFE_INTEGER }))
    .sort((a, b) => a.pos - b.pos || a.index - b.index)
  for (const { spec, pos } of indexed) {
    const at = Math.min(Math.max(0, pos), merged.length)
    merged.splice(at, 0, { kind: 'json', spec: { ...spec } })
  }
  return merged
}

/** Write a unified ordered column list back into `columns` and positioned `json_columns`. */
export function applyRowTableItems(query: Pick<PanelQuery, 'columns' | 'json_columns'>, items: RowTableItem[]) {
  const columns: string[] = []
  const jsonColumns: JsonColumnSpec[] = []
  items.forEach((item, position) => {
    if (item.kind === 'regular') {
      columns.push(item.column)
    } else {
      jsonColumns.push({ ...item.spec, position })
    }
  })
  query.columns = columns
  if (jsonColumns.length) query.json_columns = jsonColumns
  else delete query.json_columns
}

export interface DiscoveredJsonPath {
  path: string
  sample: string
}

/**
 * Walk sample JSON values to suggest extractable scalar paths (dot/bracket notation).
 * Safe on raw objects, arrays, or JSON-encoded strings.
 */
export function discoverJsonPaths(
  samples: unknown[],
  maxPaths = 24,
  maxDepth = 4,
): DiscoveredJsonPath[] {
  const found = new Map<string, string>()

  const formatSample = (value: unknown): string => {
    const text = typeof value === 'string' ? value : JSON.stringify(value)
    return text.length > 28 ? `${text.slice(0, 27)}…` : text
  }

  const walk = (node: unknown, prefix: string, depth: number) => {
    if (found.size >= maxPaths || depth > maxDepth || node === null || node === undefined) return
    if (Array.isArray(node)) {
      if (node.length > 0) {
        const nextPath = `${prefix}[0]`
        const first = node[0]
        if (first !== null && typeof first !== 'object') {
          if (!found.has(nextPath)) found.set(nextPath, formatSample(first))
        } else {
          walk(first, nextPath, depth + 1)
        }
      }
      return
    }
    if (typeof node === 'object') {
      for (const [key, val] of Object.entries(node as Record<string, unknown>)) {
        if (found.size >= maxPaths) break
        const safeKey = /^[A-Za-z_][A-Za-z0-9_]*$/.test(key)
          ? (prefix ? `${prefix}.${key}` : key)
          : `${prefix}['${key.replaceAll("'", '')}']`
        if (val === null || val === undefined) continue
        if (typeof val === 'object') {
          walk(val, safeKey, depth + 1)
        } else if (!found.has(safeKey)) {
          found.set(safeKey, formatSample(val))
        }
      }
      return
    }
    if (prefix && !found.has(prefix)) {
      found.set(prefix, formatSample(node))
    }
  }

  for (const raw of samples) {
    if (found.size >= maxPaths) break
    let parsed: unknown = raw
    if (typeof raw === 'string') {
      const trimmed = raw.trim()
      if (!trimmed.startsWith('{') && !trimmed.startsWith('[')) continue
      try {
        parsed = JSON.parse(trimmed)
      } catch {
        continue
      }
    }
    walk(parsed, '', 0)
  }

  return [...found.entries()].map(([path, sample]) => ({ path, sample }))
}

export interface Dimension {
  /** Empty for expressions. */
  column: string
  kind: DimensionKind
  json_path?: string
  expression?: string
  /** Column ID (database: column name) for each `$json` name in the expression. */
  columns?: Record<string, string>
  label?: string
}

export interface Measure {
  op: MeasureOp
  column?: string
  json_path?: string
  label?: string
}

export interface DashboardFilterCondition {
  column: string
  operator: string
  value?: unknown
  upper?: unknown
}

export interface DashboardFilterGroup {
  combinator: 'and' | 'or'
  children: (DashboardFilterGroup | DashboardFilterCondition)[]
}

export interface PanelQuery {
  columns: string[]
  json_columns?: JsonColumnSpec[]
  dimensions: Dimension[]
  split_by?: string
  measures: Measure[]
  filters?: DashboardFilterGroup
  time_column?: string
  bucket: BucketSize
  sort: { field: string; direction: SortDirection }[]
}

export interface ResultColumn {
  key: string
  label: string
  kind: string
  role: 'dimension' | 'time_bucket' | 'series' | 'measure' | 'column'
  source_column?: string
  currency?: string
  decimals?: number
}

export interface SeriesMeta {
  key: string
  label: string
  color?: string
}

export interface OptionMeta {
  key: string
  label: string
  color?: string
  archived: boolean
}

export interface QueryResult {
  kv?: KvReading[]
  bucket_bounds?: { start: string; end: string }[]
  columns: ResultColumn[]
  rows: unknown[][]
  series?: SeriesMeta[]
  resolved_range?: {
    start: string
    end: string
    time_zone: string
    start_date: string
    end_date_exclusive: string
  }
  bucket?: BucketSize
  time_zone: string
  not_filtered_by_time: boolean
  total_rows: number
  has_more: boolean
  truncated: boolean
  notice?: string
  link_labels?: Record<string, Record<string, string>>
  option_meta?: Record<string, OptionMeta[]>
  query_id?: string
  executed_at: string
}

export const TIME_RANGE_PRESETS: { value: TimeRangePreset; label: string }[] = [
  { value: 'last_15m', label: 'Last 15 minutes' },
  { value: 'last_1h', label: 'Last 1 hour' },
  { value: 'last_6h', label: 'Last 6 hours' },
  { value: 'last_24h', label: 'Last 24 hours' },
  { value: 'last_7d', label: 'Last 7 days' },
  { value: 'last_30d', label: 'Last 30 days' },
  { value: 'last_90d', label: 'Last 90 days' },
  { value: 'today', label: 'Today' },
  { value: 'this_week', label: 'This week' },
  { value: 'this_month', label: 'This month' },
  { value: 'this_year', label: 'This year' },
]

export const REFRESH_OPTIONS = [
  { value: 0, label: 'Off' },
  { value: 30, label: '30 s' },
  { value: 60, label: '1 min' },
  { value: 300, label: '5 min' },
  { value: 900, label: '15 min' },
] as const

export const WIDTH_OPTIONS: PanelWidth[] = [1, 2, 3, 4, 6, 8, 12]
export const MIN_PANEL_HEIGHT_PX = 80
export const MAX_PANEL_HEIGHT_PX = 1000
export const HEIGHT_OPTIONS: { value: PanelHeight; label: string; className: string; px: number }[] = [
  { value: 'compact', label: 'Compact', className: 'h-20', px: MIN_PANEL_HEIGHT_PX },
  { value: 'small', label: 'Small', className: 'h-56', px: 224 },
  { value: 'medium', label: 'Medium', className: 'h-72', px: 288 },
  { value: 'large', label: 'Large', className: 'h-96', px: 384 },
]

export function panelBodyHeightPx(panel: Pick<PanelLayout, 'height' | 'height_px'>): number {
  if (typeof panel.height_px === 'number' && Number.isFinite(panel.height_px)) {
    return Math.min(MAX_PANEL_HEIGHT_PX, Math.max(MIN_PANEL_HEIGHT_PX, Math.round(panel.height_px)))
  }
  return HEIGHT_OPTIONS.find((h) => h.value === panel.height)?.px ?? 288
}

export function snapPanelWidth(rawColumns: number): PanelWidth {
  let best: PanelWidth = 6
  let bestDiff = Number.POSITIVE_INFINITY
  for (const candidate of WIDTH_OPTIONS) {
    const diff = Math.abs(candidate - rawColumns)
    if (diff < bestDiff) {
      best = candidate
      bestDiff = diff
    }
  }
  return best
}

export function snapPanelHeightPx(rawPx: number): number {
  const snapped = Math.round(rawPx / 16) * 16
  return Math.min(MAX_PANEL_HEIGHT_PX, Math.max(MIN_PANEL_HEIGHT_PX, snapped))
}

export const BUCKET_OPTIONS: { value: BucketSize; label: string }[] = [
  { value: 'auto', label: 'Auto' },
  { value: 'minute', label: 'Minute' },
  { value: 'hour', label: 'Hour' },
  { value: 'day', label: 'Day' },
  { value: 'week', label: 'Week (Mon)' },
  { value: 'month', label: 'Month' },
]

export const MEASURE_OPS: { value: MeasureOp; label: string; needsColumn: boolean; needsNumeric: boolean }[] = [
  { value: 'count_rows', label: 'Count rows', needsColumn: false, needsNumeric: false },
  { value: 'count_distinct', label: 'Count distinct', needsColumn: true, needsNumeric: false },
  { value: 'sum', label: 'Sum', needsColumn: true, needsNumeric: true },
  { value: 'avg', label: 'Average', needsColumn: true, needsNumeric: true },
  { value: 'min', label: 'Minimum', needsColumn: true, needsNumeric: false },
  { value: 'max', label: 'Maximum', needsColumn: true, needsNumeric: false },
  { value: 'last', label: 'Last value', needsColumn: true, needsNumeric: false },
]

export const NUMERIC_KINDS = new Set([
  'int', 'rating', 'bigint', 'float', 'money', 'decimal', 'percentage', 'duration',
])
export const TEMPORAL_KINDS = new Set(['date', 'datetime', 'timestamp'])
export const NON_GROUPABLE_KINDS = new Set(['json', 'multi_select', 'tags'])

export function emptyDefinition(): DashboardDefinition {
  return {
    version: 1,
    default_range: { kind: 'last_7d' },
    panels: [],
  }
}

export function clonePanel(panel: Panel): Panel {
  return JSON.parse(JSON.stringify(panel)) as Panel
}

export function richTextPanel(): RichTextPanel {
  return {
    id: crypto.randomUUID(), kind: 'rich_text', title: 'Rich Text', description: '',
    width: 12, height: 'small', text: '',
  }
}

export function newPanel(tableId = ''): Panel {
  return {
    id: crypto.randomUUID(),
    title: 'New panel',
    description: '',
    width: 6,
    height: 'medium',
    source: { kind: 'internal_table', table_id: tableId },
    chart: { kind: 'bar', horizontal: false, mode: 'grouped' },
    query: {
      columns: [],
      dimensions: [],
      measures: [{ op: 'count_rows' }],
      bucket: 'auto',
      sort: [],
    },
    display: {
      x_axis_label: '',
      y_axis_label: '',
      unit: '',
      show_legend: true,
    },
  }
}

export function statValue(panel: Panel, result: QueryResult): string {
  const raw = result.rows[0]?.[0]
  if (raw == null) return 'No data'
  const { decimals, unit } = panel.display
  let value = String(raw)
  // Round the decimal string for display without passing through binary floats.
  const typed = panel.display.stat || panel.query.measures[0]?.op === 'last'
  const round = result.kv ? result.kv[0]?.kind === 'number'
    : !typed || NUMERIC_KINDS.has(result.columns[0]?.kind ?? '')
  if (round && decimals != null && Number.isInteger(decimals) && decimals >= 0 && decimals <= 10 && /^-?\d+(\.\d+)?$/.test(value)) {
    const [whole, fraction = ''] = value.replace(/^-/, '').split('.')
    const scaled = BigInt(whole + fraction.padEnd(decimals, '0').slice(0, decimals))
      + (Number(fraction[decimals]) >= 5 ? 1n : 0n)
    const digits = scaled.toString().padStart(decimals + 1, '0')
    value = (value.startsWith('-') && scaled !== 0n ? '-' : '')
      + (decimals ? `${digits.slice(0, -decimals)}.${digits.slice(-decimals)}` : digits)
  }
  return formatExactValue(value, result.columns[0], unit, undefined, result)
}

export function selectableBuckets(result: QueryResult) {
  const bounds = result.bucket_bounds
  if (!Array.isArray(bounds) || !bounds.length || bounds.length !== result.rows.length
    || result.not_filtered_by_time || !result.resolved_range
    || bounds[0]?.start !== result.resolved_range.start
    || bounds.at(-1)?.end !== result.resolved_range.end) return []
  for (const [i, b] of bounds.entries()) {
    if (!b || typeof b.start !== 'string' || typeof b.end !== 'string'
      || !(Date.parse(b.start) < Date.parse(b.end))
      || (i > 0 && b.start !== bounds[i - 1]?.end)) return []
  }
  return bounds
}

export function formatExactValue(
  raw: unknown,
  col?: ResultColumn,
  unit = '',
  decimals?: number,
  result?: QueryResult,
): string {
  if (col?.role === 'dimension' && !col.source_column) {
    // Expression groups have no unit. Rows without a value form their own group.
    return raw === null || raw === undefined ? '(empty)' : String(raw)
  }
  if (raw === null || raw === undefined) return '—'
  if (typeof raw === 'object') return JSON.stringify(raw)
  if (col?.source_column && result?.link_labels?.[col.source_column]) {
    const label = result.link_labels[col.source_column]?.[String(raw)]
    if (label) return label
  }
  if (col?.source_column && result?.option_meta?.[col.source_column]) {
    const opt = result.option_meta[col.source_column]?.find((o) => o.key === String(raw))
    if (opt) return opt.archived ? `${opt.label} (archived)` : opt.label
  }
  const str = String(raw)
  if (col?.kind === 'percentage') return `${str}%`
  if (col?.kind === 'rating') return `${str} ★`
  if (col?.kind === 'duration') return `${str} s`
  if (col?.kind === 'money') return unit ? `${str} ${unit}` : str
  if (decimals !== undefined && decimals !== null && typeof raw === 'number' && Number.isFinite(raw)) {
    return unit ? `${raw.toFixed(decimals)} ${unit}` : raw.toFixed(decimals)
  }
  if (unit && (col?.role === 'measure' || NUMERIC_KINDS.has(col?.kind ?? ''))) {
    return `${str} ${unit}`
  }
  return str
}

export function resolveCategoryLabel(raw: unknown, col: ResultColumn | undefined, result: QueryResult): string {
  if (raw === null || raw === undefined || raw === '') return '(empty)'
  const key = String(raw)
  if (col?.source_column) {
    const linkLabel = result.link_labels?.[col.source_column]?.[key]
    if (linkLabel) return linkLabel
    const opt = result.option_meta?.[col.source_column]?.find((o) => o.key === key)
    if (opt) return opt.label
  }
  return key
}

export function resolveCategoryColor(raw: unknown, col: ResultColumn | undefined, result: QueryResult): string | undefined {
  if (!col?.source_column || raw === null || raw === undefined) return undefined
  const opt = result.option_meta?.[col.source_column]?.find((o) => o.key === String(raw))
  return opt?.color || undefined
}

/** Read categorical chart palette from active CSS theme tokens, deriving fallbacks for custom schemes. */
export function chartColors(root: Element = document.documentElement): string[] {
  const style = getComputedStyle(root)
  const palette: string[] = []
  for (let i = 1; i <= 10; i++) {
    const val = style.getPropertyValue(`--chart-${i}`).trim()
    if (val) palette.push(val)
  }
  if (palette.length >= 6) return palette
  const seeds = ['--primary', '--info', '--success', '--warning', '--destructive', '--muted-foreground']
    .map((token) => style.getPropertyValue(token).trim())
    .filter(Boolean)
  return seeds.length
    ? seeds
    : ['#3b82f6', '#10b981', '#f59e0b', '#8b5cf6', '#ef4444', '#06b6d4', '#eab308', '#14b8a6', '#6366f1', '#64748b']
}

export function chartThemeTokens(root: Element = document.documentElement) {
  const style = getComputedStyle(root)
  return {
    text: style.getPropertyValue('--foreground').trim() || '#111827',
    muted: style.getPropertyValue('--muted-foreground').trim() || '#6b7280',
    border: style.getPropertyValue('--border').trim() || '#e5e7eb',
    popover: style.getPropertyValue('--popover').trim() || '#ffffff',
    palette: chartColors(root),
  }
}

export function widthSpanClass(width: number): string {
  switch (width) {
    case 1: return 'panel-one md:col-span-3 col-span-12'
    case 2: return 'lg:col-span-2 md:col-span-4 col-span-12'
    case 3: return 'lg:col-span-3 md:col-span-6 col-span-12'
    case 4: return 'lg:col-span-4 md:col-span-6 col-span-12'
    case 8: return 'lg:col-span-8 md:col-span-12 col-span-12'
    case 12: return 'col-span-12'
    default: return 'lg:col-span-6 md:col-span-12 col-span-12'
  }
}

export function heightClass(height: PanelHeight): string {
  return HEIGHT_OPTIONS.find((h) => h.value === height)?.className ?? 'h-72'
}

export function rangeFromQuery(query: Record<string, unknown>, fallback: TimeRange): TimeRange {
  const preset = typeof query.range === 'string' ? query.range : ''
  if (preset === 'custom' && typeof query.start === 'string' && typeof query.end === 'string') {
    return { kind: 'custom', start: query.start, end: query.end }
  }
  if (TIME_RANGE_PRESETS.some((p) => p.value === preset)) {
    return { kind: preset as TimeRangePreset }
  }
  return fallback
}

export function rangeToQuery(range: TimeRange): Record<string, string | undefined> {
  if (range.kind === 'custom') {
    return { range: 'custom', start: range.start, end: range.end }
  }
  return { range: range.kind, start: undefined, end: undefined }
}

export const COMMON_TIME_ZONES = [
  'UTC',
  'Europe/Berlin',
  'Europe/London',
  'Europe/Paris',
  'Europe/Zurich',
  'America/New_York',
  'America/Chicago',
  'America/Denver',
  'America/Los_Angeles',
  'Asia/Tokyo',
  'Asia/Singapore',
  'Australia/Sydney',
] as const

/** Compact numeric formatter for chart axis ticks only (never tooltips or View data). */
export function formatCompactAxis(value: number, unit = ''): string {
  if (!Number.isFinite(value)) return ''
  const abs = Math.abs(value)
  let formatted: string
  if (abs >= 1_000_000_000) formatted = `${(value / 1_000_000_000).toFixed(abs >= 10_000_000_000 ? 0 : 1)}B`
  else if (abs >= 1_000_000) formatted = `${(value / 1_000_000).toFixed(abs >= 10_000_000 ? 0 : 1)}M`
  else if (abs >= 10_000) formatted = `${(value / 1_000).toFixed(abs >= 100_000 ? 0 : 1)}K`
  else formatted = String(value)
  return unit ? `${formatted} ${unit}` : formatted
}

/** Map native SQL column types (PostgreSQL, MySQL, MariaDB, SQL Server) to dashboard kinds. */
export function classifyDbColumnKind(nativeType: string): string {
  const t = nativeType.toLowerCase()
  if (t.includes('bool') || t === 'bit') return 'boolean'
  if (t.includes('json')) return 'json'
  if (t.includes('timestamptz') || t.includes('timestamp with time zone') || t.includes('datetimeoffset')) return 'timestamp'
  if (t.includes('datetime') || t.includes('timestamp')) return 'datetime'
  if (t === 'date') return 'date'
  if (t.includes('time')) return 'time'
  if (t.includes('bigint') || t.includes('int8')) return 'bigint'
  if (t.includes('int') || t.includes('serial')) return 'int'
  if (t.includes('decimal') || t.includes('numeric') || t.includes('money')) return 'decimal'
  if (t.includes('float') || t.includes('double') || t.includes('real')) return 'float'
  return 'varchar'
}

export function isAdditiveSumResult(panel: Panel, result: QueryResult): string | undefined {
  if (panel.chart.kind !== 'pie') return undefined
  const op = panel.query.measures[0]?.op
  if (op !== 'count_rows' && op !== 'sum') return undefined
  let allInt = true
  let intTotal = 0n
  let floatTotal = 0
  for (const row of result.rows) {
    const raw = row[1]
    if (raw === null || raw === undefined || raw === '') continue
    const s = String(raw).trim()
    if (/^-?\d+$/.test(s)) {
      intTotal += BigInt(s)
    } else {
      allInt = false
    }
    const n = Number(s)
    if (Number.isFinite(n)) floatTotal += n
  }
  return allInt ? intTotal.toString() : String(Math.round(floatTotal * 100) / 100)
}

function escapeCsvCell(value: unknown): string {
  let text = value === null || value === undefined ? '' : String(value)
  // Neutralize spreadsheet formula prefixes on exported text cells.
  if (/^(?:\s*[=+\-@]|[\t\r\n])/.test(text) && !/^-?\d+(\.\d+)?$/.test(text)) {
    text = `'${text}`
  }
  if (/[",\n\r]/.test(text)) return `"${text.replaceAll('"', '""')}"`
  return text
}

export function buildCsv(panel: Panel, result: QueryResult): string {
  if (result.kv && panel.chart.kind !== 'table') {
    const reading = result.kv[0]
    return [
      [result.columns[0]?.label, 'Type', 'State', 'Last update', 'Expiry'],
      [formatExactValue(result.rows[0]?.[0] ?? '', result.columns[0], result.rows[0]?.[0] == null ? '' : panel.display.unit),
        reading?.kind, reading?.state, reading?.updated_at, reading?.expires_at],
    ].map(row => row.map(escapeCsvCell).join(',')).join('\r\n')
  }
  const header = result.columns.map((c) => escapeCsvCell(c.label)).join(',')
  const lines = result.rows.map((row) =>
    result.columns
      .map((col, idx) => {
        const value = row[idx]
        if (value == null) return ''
        if (typeof value === 'object') return escapeCsvCell(JSON.stringify(value))
        return escapeCsvCell(formatExactValue(value, col, panel.display.unit, panel.display.decimals, result))
      })
      .join(','),
  )
  return [header, ...lines].join('\r\n')
}

export function buildJson(result: QueryResult, page: number): string {
  const range = result.resolved_range
  return JSON.stringify({
    columns: result.columns.map(({ key, label, kind }) => ({ key, label, kind })),
    rows: result.rows,
    kv: result.kv,
    time_zone: result.time_zone,
    resolved_range: range ? { start: range.start, end: range.end } : null,
    page,
    has_more: result.has_more,
    truncated: result.truncated,
    bucket_bounds: result.bucket_bounds?.map(({ start, end }) => ({ start, end })),
  }, null, 2)
}

export function downloadData(panel: Panel, result: QueryResult, page: number, format: 'json' | 'csv') {
  const blob = format === 'json'
    ? new Blob([buildJson(result, page)], { type: 'application/json;charset=utf-8' })
    : new Blob([buildCsv(panel, result)], { type: 'text/csv;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  const safeName = (panel.title || 'dashboard-data').toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '')
  link.href = url
  link.download = `${safeName || 'dashboard-data'}.${format}`
  document.body.appendChild(link)
  link.click()
  link.remove()
  URL.revokeObjectURL(url)
}

export function panelStarter(kind: ChartConfig['kind']): Panel {
  const base = newPanel()
  if (kind === 'bar') {
    base.title = 'Breakdown by category'
    base.chart = { kind: 'bar', horizontal: false, mode: 'grouped' }
  } else if (kind === 'stat' || kind === 'gauge') {
    if (kind === 'stat') base.hide_header = true
    base.title = kind === 'stat' ? 'Single value' : 'Gauge'
    base.width = kind === 'stat' ? 3 : 4
    base.height = 'small'
    base.chart = kind === 'stat' ? { kind } : { kind, min: 0, max: 100 }
  } else if (kind === 'tree' || kind === 'treemap' || kind === 'funnel' || kind === 'parallel' || kind === 'radar') {
    base.title = kind.charAt(0).toUpperCase() + kind.slice(1)
    base.chart = { kind }
    base.query.dimensions = [{ column: '', kind: 'category' }]
    if (kind === 'parallel' || kind === 'radar') {
      base.query.measures.push({ op: 'sum', column: '' })
      if (kind === 'radar') base.query.measures.push({ op: 'avg', column: '' })
    }
  } else if (kind === 'line' || kind === 'area') {
    base.title = 'Trend over time'
    base.width = 12
    base.chart = { kind, show_points: true, connect_gaps: false }
    base.query.dimensions = [{ column: '', kind: 'time_bucket' }]
  } else if (kind === 'pie') {
    base.title = 'Share by category'
    base.width = 4
    base.chart = { kind: 'pie', donut: true }
  } else {
    base.title = 'Records table'
    base.width = 12
    base.chart = { kind: 'table', page_size: 25 }
    base.query.measures = []
  }
  return base
}

export function errorSummary(kind?: string): { title: string; hint: string } {
  switch (kind) {
    case 'missing_source':
      return { title: 'Source unavailable', hint: 'The table or database connection no longer exists. Edit this panel to select another source.' }
    case 'missing_column':
      return { title: 'Column unavailable', hint: 'A field used by this panel was removed or renamed. Edit this panel to update its columns.' }
    case 'missing_permission':
      return { title: 'Access restricted', hint: 'Your role or API token does not allow reading this panel’s data source.' }
    case 'timeout':
      return { title: 'Query timed out', hint: 'Narrow the time range, choose a coarser bucket, or add a filter and retry.' }
    case 'no_worker':
      return { title: 'No worker available', hint: 'No running worker picked up this database query within 30 seconds.' }
    case 'limit_exceeded':
      return { title: 'Result limit exceeded', hint: 'Narrow the time range or reduce categories/buckets to fit within 5,000 points and 1 MiB.' }
    default:
      return { title: 'Could not load panel', hint: 'Check the source configuration and try again.' }
  }
}
