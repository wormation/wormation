import type { DateFormat, ExpressionFunction } from '@/gen/wormation/v1/flow_pb'
import { InternalColumnKind as Kind } from '@/gen/wormation/v1/table_pb'

type TemporalKind = Kind.DATE | Kind.TIME | Kind.DATETIME | Kind.TIMESTAMP
export type TemporalTarget = { kind: TemporalKind; internal: boolean }
export type FormatMode = 'formatDate' | 'parseDate'

export function supportsFormat(format: DateFormat, mode?: FormatMode) {
  if (mode === 'parseDate') return !format.formatOnly
  if (mode === 'formatDate') return !format.parseOnly
  return true
}

export function tableTarget(kind: Kind): TemporalTarget | undefined {
  switch (kind) {
    case Kind.DATE: case Kind.TIME: case Kind.DATETIME: case Kind.TIMESTAMP:
      return { kind, internal: true }
  }
}

export function databaseTarget(driver?: string, nativeType?: string): TemporalTarget | undefined {
  const type = nativeType?.toLowerCase().replace(/\(\d+\)/u, '').trim()
  if (driver === 'integration.oracle') {
    switch (type) {
      case 'date': case 'timestamp': return { kind: Kind.DATETIME, internal: false }
      case 'timestamp with time zone': case 'timestamp with local time zone': return { kind: Kind.TIMESTAMP, internal: false }
      default: return
    }
  }
  if (driver !== 'integration.postgres') return
  switch (type) {
    case 'timestamp with time zone': case 'timestamptz': return { kind: Kind.TIMESTAMP, internal: false }
    case 'timestamp without time zone': case 'timestamp': return { kind: Kind.DATETIME, internal: false }
    case 'date': return { kind: Kind.DATE, internal: false }
    case 'time without time zone': case 'time': return { kind: Kind.TIME, internal: false }
  }
}

export const nowTemplate = '{{ $now }}'
export const emptyTemplate = (text: string) => /^(?:\s*|\s*\{\{\s*\}\}\s*)$/u.test(text)

export function isBareClock(text: string, target?: TemporalTarget) {
  if (!target?.internal) return false
  const source = text.trim()
  return source === '$now' || source === 'now()'
}

// Use a fixed instant so the examples stay still while the author is typing.
// The inserted expression always reads the worker's clock.
function exampleParts(zone: string, instant = '2026-03-05T13:08:09Z') {
  let date = ''
  let time = ''
  let offset = ''
  try {
    const parts = new Intl.DateTimeFormat('en-GB', {
      timeZone: zone, year: 'numeric', month: '2-digit', day: '2-digit',
      hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23', timeZoneName: 'longOffset',
    }).formatToParts(new Date(instant))
    const part = (key: Intl.DateTimeFormatPartTypes) => parts.find(({ type }) => type === key)?.value ?? ''
    date = `${part('year')}-${part('month')}-${part('day')}`
    time = `${part('hour')}:${part('minute')}:${part('second')}`
    offset = part('timeZoneName').replace('GMT', '') || '+00:00'
  } catch {
    // The host may support a newer zone than this browser's Intl database.
  }
  return { date, time, offset }
}

export function dateRecipes(choice: string, target?: TemporalTarget, functions: readonly ExpressionFunction[] = [], flowZone = 'UTC') {
  const zone = choice === 'flow' ? flowZone : choice
  const quoted = JSON.stringify(zone)
  const optionalZone = choice === 'flow' ? '' : `, ${quoted}`
  // Keep the previous recipes usable while loading the catalog and on older servers.
  function localClock(name: 'toDateString' | 'toTimeString' | 'toDateTimeString', fallback: string) {
    return functions.some(fn => fn.name === name)
      ? `$now.${name}(${choice === 'flow' ? '' : quoted})`
      : fallback
  }
  const { date, time, offset } = exampleParts(zone)
  // Internal Table timestamps return the same instant in UTC. In text the
  // standalone clock includes the flow's offset, even in a PostgreSQL field.
  const now = exampleParts(target?.internal && target.kind === Kind.TIMESTAMP ? 'UTC' : flowZone)
  const earlier = exampleParts(zone, '2026-03-05T12:53:09Z')
  const clockExamples = {
    [Kind.TIMESTAMP]: now.date && `${now.date}T${now.time}${now.offset}`,
    [Kind.DATETIME]: now.date && `${now.date}T${now.time}`,
    [Kind.DATE]: now.date,
    [Kind.TIME]: now.time,
  } satisfies Record<TemporalKind, string>
  const clockKind = target?.internal ? target.kind : Kind.TIMESTAMP
  const recipes = [
    { title: 'Now', example: '$now', result: clockExamples[clockKind], kind: clockKind },
    { title: 'Today', example: localClock('toDateString', `today(${choice === 'flow' ? '' : quoted})`), result: date, kind: Kind.DATE },
    { title: 'Local date and time', example: localClock('toDateTimeString', `formatDate($now, "%Y-%m-%dT%H:%M:%S"${optionalZone})`), result: date && `${date}T${time}`, kind: Kind.DATETIME },
    { title: 'Local time', example: localClock('toTimeString', `formatDate($now, "%H:%M:%S"${optionalZone})`), result: time, kind: Kind.TIME },
    { title: '15 minutes ago', example: `$now.sub(15, "minutes"${optionalZone})`, result: earlier.date && `${earlier.date}T${earlier.time}${earlier.offset}` },
    { title: 'Start of day', example: `$now.startOf("day"${optionalZone})`, result: date && `${date}T00:00:00${offset}` },
    { title: 'Format a date', example: `formatDate($now, "%d.%m.%Y"${optionalZone})`, result: date.split('-').reverse().join('.') },
  ]
  if (target) recipes.sort((a, b) => Number(b.kind === target.kind) - Number(a.kind === target.kind))
  return recipes
}
