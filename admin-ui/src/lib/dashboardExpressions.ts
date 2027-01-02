import { fieldSegment } from '@/flow/dataMapping'
import type { DashboardDefinition, Dimension } from '@/lib/dashboards'

/** Functions the server can translate to SQL (`crates/dashboards/src/expression.rs`). */
export const GROUP_FUNCTIONS = new Set([
  'lower', 'upper', 'trim', 'contains', 'startsWith', 'endsWith', 'round', 'floor', 'ceil', 'abs',
  'toString', 'isEmpty', 'defaultIfEmpty', 'startOf', 'formatDate',
])
const GROUP_DATE_CODES = /^(?:%[YmdHMuGV]|[^%])+$/

export const isGroupDateFormat = (code: string) => GROUP_DATE_CODES.test(code)

export const DATE_PARTS = [
  { value: 'hour', label: 'Hour of day', code: '%H' },
  { value: 'weekday', label: 'Day of week', code: '%u' },
  { value: 'month', label: 'Month of year', code: '%m' },
] as const

export interface NamedColumn { id: string; name: string; kind: string }

const COLUMN = /\$json(?:\.([\p{L}_$][\p{L}\p{N}_$]*)|\[\s*("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')\s*\])/gu

function matchedName(name: string | undefined, quoted: string | undefined): string {
  if (name !== undefined) return name
  try {
    if (quoted?.startsWith("'")) quoted = `"${quoted.slice(1, -1).replaceAll("\\'", "'").replaceAll('"', '\\"')}"`
    return String(JSON.parse(quoted ?? '""'))
  } catch {
    return ''
  }
}

export function expressionColumns(expression: string): string[] {
  return [...new Set([...expression.matchAll(COLUMN)].map((m) => matchedName(m[1], m[2])).filter(Boolean))]
}

/** Map each name to its column ID. Known names keep their ID unless that column was deleted and replaced. */
export function mapExpressionColumns(
  expression: string, columns: NamedColumn[], known: Record<string, string> = {},
): Record<string, string> {
  const map: Record<string, string> = {}
  for (const name of expressionColumns(expression)) {
    const saved = Object.hasOwn(known, name) ? known[name] : undefined
    const id = columns.some((c) => c.id === saved) ? saved : columns.find((c) => c.name === name)?.id ?? saved
    if (id) map[name] = id
  }
  return map
}

/** Show the current names of columns that were renamed since the panel was saved. */
export function refreshExpressionNames(dimension: Dimension, columns: NamedColumn[]): Dimension {
  const map = dimension.columns
  if (dimension.kind !== 'expression' || !dimension.expression || !map) return dimension
  const names = new Map(Object.entries(map).flatMap(([name, id]) => {
    const current = columns.find((c) => c.id === id)?.name
    return current ? [[name, current] as const] : []
  }))
  if (![...names].some(([name, current]) => name !== current)) return dimension
  const expression = dimension.expression.replace(COLUMN, (source, name, quoted) => {
    const current = names.get(matchedName(name, quoted))
    return current ? `$json${fieldSegment(current)}` : source
  })
  const renamed = Object.entries(map).map(([name, id]) => [names.get(name) ?? name, id])
  return { ...dimension, expression, columns: Object.fromEntries(renamed) }
}

export function datePartExpression(column: string, code: string): string {
  return `{{ $json${fieldSegment(column)}.formatDate("${code}") }}`
}

/** A working expression to start from, chosen by the type of the current column. */
export function starterExpression(column?: NamedColumn): string {
  if (!column) return '{{  }}'
  const field = `$json${fieldSegment(column.name)}`
  switch (column.kind) {
    case 'date': return `{{ ${field}.formatDate("%u") }}`
    case 'datetime':
    case 'timestamp': return `{{ ${field}.formatDate("%H") }}`
    case 'boolean': return `{{ ${field} ? "Yes" : "No" }}`
    case 'int': case 'rating': case 'bigint': case 'float': case 'money': case 'decimal':
    case 'percentage': case 'duration': return `{{ floor(${field} / 50) * 50 }}`
    default: return `{{ ${field}.trim() }}`
  }
}

/** The lowest definition version that supports every panel, never below the current one. */
export function definitionVersion({ version, panels }: DashboardDefinition): number {
  for (const panel of panels) {
    if (panel.row_id || panel.hide_header || panel.width < 3 || panel.height === 'compact' || (panel.height_px ?? 180) < 180) {
      version = Math.max(5, version)
    }
    if (panel.kind === 'rich_text') {
      version = Math.max(4, version)
      continue
    }
    if (panel.source.kind === 'kv_store' || panel.display.stat || panel.query.measures.some(m => m.op === 'last')) {
      version = Math.max(5, version)
    }
    if (panel.query.dimensions.some((d) => d.kind === 'expression')) version = Math.max(3, version)
    if (!['bar', 'line', 'pie', 'table'].includes(panel.chart.kind)) version = Math.max(2, version)
  }
  return version
}
