import { NUMERIC_KINDS, statValue, type KvReading, type Panel, type QueryResult, type StatLabel } from './dashboards'
import { kvType, kvTypes } from './kvValue'

function isReading(value: unknown): value is KvReading {
  const timestamp = (v: unknown) => v === null || (typeof v === 'string' && Number.isFinite(Date.parse(v)))
  return !!value && typeof value === 'object'
    && 'kind' in value && typeof value.kind === 'string'
    && (!('source_kind' in value) || typeof value.source_kind === 'string')
    && 'state' in value && typeof value.state === 'string'
    && ['present', 'null', 'missing', 'property_missing', 'type_mismatch'].includes(value.state)
    && 'updated_at' in value && timestamp(value.updated_at)
    && 'expires_at' in value && timestamp(value.expires_at)
}

/** A malformed or absent deadline must never leave a heartbeat on screen indefinitely. */
export function parseKvResult(json: string, count: number): QueryResult {
  const value: unknown = JSON.parse(json)
  if (!value || typeof value !== 'object'
    || !('kv' in value) || !Array.isArray(value.kv) || value.kv.length !== count || !value.kv.every(isReading)
    || !('executed_at' in value) || typeof value.executed_at !== 'string' || !Number.isFinite(Date.parse(value.executed_at))
    || !('time_zone' in value) || typeof value.time_zone !== 'string'
    || !('columns' in value) || !Array.isArray(value.columns) || !value.columns.length
    || !value.columns.every(c => c && typeof c.label === 'string' && typeof c.key === 'string'
      && typeof c.kind === 'string' && (c.role === 'measure' || c.role === 'column'))
    || !('rows' in value) || !Array.isArray(value.rows) || value.rows.length !== count
    || !value.rows.every(Array.isArray)) throw new Error('Invalid KV panel response.')
  return {
    columns: value.columns, rows: value.rows, kv: value.kv, executed_at: value.executed_at,
    time_zone: value.time_zone, total_rows: count, not_filtered_by_time: true, truncated: false, has_more: false,
  }
}

// Compare significant digits when numbers on opposite sides of a threshold
// round to the same JS Number, including bounds rendered in exponent notation.
function decimalParts(value: string) {
  const match = /^(-?)(\d+)(?:\.(\d+))?(?:[eE]([+-]?\d+))?$/.exec(value)
  if (!match) return
  const [, sign, whole = '', fraction = '', exponent = '0'] = match
  const digits = (whole + fraction).replace(/^0+/, '')
  return {
    sign: !digits ? 0 : sign ? -1 : 1,
    magnitude: digits.length + Number(exponent) - fraction.length,
    digits: digits.replace(/0+$/, ''),
  }
}

export function compareValues(a: unknown, b: unknown, numeric: boolean) {
  const left = String(a)
  const right = String(b)
  if (!numeric) return left.localeCompare(right)
  const x = Number(left)
  const y = Number(right)
  if (Number.isNaN(x) || Number.isNaN(y)) return left.localeCompare(right)
  if (x < y) return -1
  if (x > y) return 1
  if (left === right) return 0
  const first = decimalParts(left)
  const second = decimalParts(right)
  if (!first || !second) return 0
  if (first.sign !== second.sign) return first.sign - second.sign
  if (!first.sign) return 0
  if (first.magnitude !== second.magnitude) return (first.magnitude - second.magnitude) * first.sign
  if (first.digits === second.digits) return 0
  return first.digits < second.digits ? -first.sign : first.sign
}

interface Presentation extends StatLabel {
  detail?: string
  stale?: boolean
  json?: boolean
}

function wallClock(zone: string) {
  const formatter = new Intl.DateTimeFormat('sv-SE', {
    timeZone: zone, year: 'numeric', month: '2-digit', day: '2-digit',
    hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23',
  })
  return (time: number) => formatter.format(time).replace(' ', 'T')
}

// Try offsets on both sides of any local clock change. Only a unique round trip
// identifies an instant for elapsed-time calculations.
function localInstant(local: string, zone: string) {
  const wall = wallClock(zone)
  const time = Date.parse(`${local}Z`)
  const matches = new Set<number>()
  for (const shift of [-86400000, 0, 86400000]) {
    const sample = Math.floor((time + shift) / 1000) * 1000
    const candidate = time + sample - Date.parse(`${wall(sample)}Z`)
    if (wall(candidate) === `${local.slice(0, 19)}${local.length === 16 ? ':00' : ''}`) matches.add(candidate)
  }
  return matches.size === 1 ? [...matches][0] : undefined
}

function relative(seconds: number) {
  const fmt = new Intl.RelativeTimeFormat(undefined, { numeric: 'auto' })
  if (Math.abs(seconds) < 60) return fmt.format(Math.trunc(seconds), 'second')
  if (Math.abs(seconds) < 3600) return fmt.format(Math.trunc(seconds / 60), 'minute')
  if (Math.abs(seconds) < 86400) return fmt.format(Math.trunc(seconds / 3600), 'hour')
  return fmt.format(Math.trunc(seconds / 86400), 'day')
}

export function presentStat(panel: Panel, result: QueryResult, now: number): Presentation {
  const rules = panel.display.stat
  const reading = result.kv?.[0]
  const raw = result.rows[0]?.[0]
  const kind = result.columns[0]?.kind ?? ''
  if (reading?.state === 'type_mismatch') {
    const type = kvTypes.get(kvType(reading.source_kind ?? ''))
    if (type && reading.source_kind !== 'object' && reading.source_kind !== 'array') {
      return { label: `${type} has no properties`, detail: 'Edit the panel and choose Use whole value.' }
    }
    return { label: 'Incompatible value', detail: 'Check the property path and array type.' }
  }
  if (reading?.state === 'missing') return rules?.missing ?? { label: 'No data' }
  if (reading?.state === 'property_missing') return rules?.property_missing ?? { label: 'Property missing' }
  if (raw == null) return rules?.null ?? { label: reading ? 'No value' : 'No data' }
  if (reading?.kind === 'object' || reading?.kind === 'array') {
    // JSON text preserves nested numbers. It must not match a Text rule.
    const detail = rules?.date_format || rules?.stale_seconds ? 'Expected a date or time'
      : rules?.thresholds.length || rules?.base ? 'Expected a number' : undefined
    return { label: String(raw), json: true, detail }
  }
  const numeric = (NUMERIC_KINDS.has(kind) || typeof raw === 'number')
    && /^-?\d+(\.\d+)?([eE][+-]?\d+)?$/.test(String(raw))
  const mapped = rules?.mappings.find(({ value }) => numeric
    ? typeof value === 'number' && compareValues(raw, value, true) === 0
    : raw === value)?.show
  const normal = { label: raw === '' ? 'Empty text' : statValue(panel, result) }
  if (rules?.date_format || rules?.stale_seconds) {
    const day = kind === 'date'
    const instant = kind === 'timestamp'
    if (typeof raw !== 'string' || (!day && !instant && kind !== 'datetime')) {
      return { label: 'Expected a date or time', detail: String(raw) }
    }
    const input = raw.replace(' ', 'T')
    // PostgreSQL may render a whole-hour offset as +02 rather than +02:00.
    const time = Date.parse(instant ? input.replace(/([+-]\d\d)$/, '$1:00') : `${input}Z`)
    if (!Number.isFinite(time)) return { label: raw, detail: 'Invalid date or time' }
    const zone = result.time_zone || 'UTC'
    const absolute = instant ? `${wallClock(zone)(time)} ${zone}` : input
    let label = absolute
    if (rules.date_format === 'localized') {
      label = new Intl.DateTimeFormat(undefined, {
        timeZone: instant ? zone : 'UTC', dateStyle: 'medium', timeStyle: day ? undefined : 'medium',
      }).format(time)
    }
    if (rules.date_format === 'relative' || rules.stale_seconds) {
      if (day) return { label: input, detail: 'Elapsed time requires a date and time.' }
      const observed = instant ? time : localInstant(input, zone)
      if (observed === undefined) return { label: raw, detail: `Ambiguous or nonexistent time in ${zone}` }
      const age = (now - observed) / 1000
      if (rules.date_format === 'relative') label = relative(-age)
      return { ...(mapped ?? { label }), detail: instant ? absolute : `${absolute} ${zone}`, stale: rules.stale_seconds !== undefined && age >= rules.stale_seconds }
    }
    return mapped ?? { label }
  }
  if (mapped) return mapped
  if (rules && (rules.thresholds.length || rules.base)) {
    if (!numeric) return { label: 'Expected a number', detail: String(raw) }
    let band = rules.base
    for (const threshold of rules.thresholds) {
      if (compareValues(raw, threshold.from, true) < 0) break
      band = threshold.show
    }
    return { ...normal, color: band?.color, detail: band?.label }
  }
  return normal
}

export function expiryDelay(result: QueryResult, elapsedMs: number) {
  const deadlines = result.kv?.flatMap(r => r.expires_at ? [Date.parse(r.expires_at)] : []) ?? []
  if (!deadlines.length) return undefined
  return Math.max(0, Math.min(...deadlines) - Date.parse(result.executed_at) - elapsedMs)
}
