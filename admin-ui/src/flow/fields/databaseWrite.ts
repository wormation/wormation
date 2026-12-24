import { record } from './mapping'
import type { Config } from '../schema'

type Scalar = string | number | boolean | null
export type WriteField = { column: string } & ({ literal: Scalar } | { expression: string })

function scalar(value: unknown): value is Scalar {
  return value === null || typeof value === 'string' || typeof value === 'boolean'
    || (typeof value === 'number' && Number.isFinite(value) && (!Number.isInteger(value) || Number.isSafeInteger(value)))
}

export function writeFields(value: unknown): WriteField[] | undefined {
  if (value === undefined) return []
  if (!Array.isArray(value)) return
  const fields: WriteField[] = []
  const seen = new Set<string>()
  for (const entry of value) {
    if (!record(entry) || typeof entry.column !== 'string' || seen.has(entry.column)
      || Object.keys(entry).length !== 2) return
    seen.add(entry.column)
    if (scalar(entry.literal)) fields.push({ column: entry.column, literal: entry.literal })
    else if (typeof entry.expression === 'string') fields.push({ column: entry.column, expression: entry.expression })
    else return
  }
  return fields
}

// Only convert static scalar objects. JSON.parse alone silently rounds numbers
// and collapses duplicate keys, so compare the non-whitespace tokens as well.
function staticFields(source: string) {
  if (!source.trim()) return []
  if (source.includes('{{')) return
  try {
    const parsed: unknown = JSON.parse(source)
    if (!record(parsed)) return
    const compact = source.replace(/"(?:\\.|[^"\\])*"|\s+/g, token => token.startsWith('"') ? token : '')
    if (JSON.stringify(parsed) !== compact || Object.keys(parsed).length > 128) return
    return writeFields(Object.entries(parsed).map(([column, literal]) => ({ column, literal })))
  } catch {
    return
  }
}

export function switchWriteMode(config: Config, reset = false): Config | undefined {
  const next = { ...config }
  if (typeof config.values === 'string') {
    const fields = reset ? [] : staticFields(config.values)
    if (!fields || (!reset && config.writeFields !== undefined)) return
    delete next.values
    next.writeFields = fields
  } else {
    const fields = reset ? [] : writeFields(config.writeFields)
    if (!fields || fields.some(field => 'expression' in field)) return
    const values = Object.fromEntries(fields.map(field => [field.column, 'literal' in field ? field.literal : undefined]))
    const source = JSON.stringify(values, null, 2)
    if (source.includes('{{')) return
    delete next.writeFields
    next.values = source
  }
  if (reset) delete next.keys
  return next
}

export function columnValid(column: string, driver: string | undefined, legacy: boolean) {
  if (legacy) return /^[a-zA-Z_]\w{0,62}$/.test(column)
  if (driver === 'integration.mssql') return !!column && !column.includes('\0') && column.length <= 128
  if (driver === 'integration.oracle') return !!column && !column.includes('\0') && !column.includes('"') && new TextEncoder().encode(column).length <= 128
  return !!column && !column.includes('\0') && (driver === 'integration.postgres'
    ? new TextEncoder().encode(column).length <= 63 : Array.from(column).length <= 64)
}
