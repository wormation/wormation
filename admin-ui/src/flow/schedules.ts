import type { PublishedSchedule, ScheduleBucket } from '@/gen/wormation/v1/flow_pb'
import { guided, summary } from './fields/schedule'
import { statuses } from '@/views/executionStats'

export type Scale = 'timeline' | 'day' | 'week' | 'month'
export type Selection = { row: PublishedSchedule; bucket?: ScheduleBucket }
export type Entry = Required<Selection>
export const hour = 3600000
const day = 24 * hour
export const scales = [{ value: 'day', label: 'Day' }, { value: 'week', label: 'Week' }, { value: 'month', label: 'Month' }]
export const zooms = [1, 6, 12, 24].map(h => ({ value: String(h), label: `${h}h` }))
export const states = [
  { value: 'active', label: 'Active' },
  { value: 'all', label: 'All states' },
  { value: 'scheduled', label: 'Scheduled' },
  { value: 'inactive', label: 'Inactive' },
  { value: 'overdue', label: 'Overdue' },
  { value: 'unregistered', label: 'Unregistered' },
  { value: 'exhausted', label: 'No next occurrence' },
  { value: 'unavailable', label: 'Unavailable' },
]

export function stateLabel(row: PublishedSchedule) {
  if (row.state === 'historical') return 'History only'
  return states.find(s => s.value === row.state)?.label ?? 'Unavailable'
}

export function recurrence(row: PublishedSchedule) {
  const rule = guided(row.expression)
  return rule ? summary(rule, row.timezone) : [row.expression, row.timezone].filter(Boolean).join(' · ')
}

export function countLabel(count: number) {
  return count >= 100 ? '100+' : String(count)
}

export function recorded(bucket: ScheduleBucket) {
  return Object.keys(bucket.outcomes).length > 0
}

export function outcomes(bucket: ScheduleBucket) {
  return statuses.filter(item => bucket.outcomes[item.value])
}

export function outcomeLabel(bucket: ScheduleBucket) {
  return outcomes(bucket).map(item => `${bucket.outcomes[item.value]} ${item.value}`).join(', ')
}

export function entries(rows: PublishedSchedule[]) {
  return rows.flatMap(row => [...row.runs, ...row.starts].map(bucket => ({ row, bucket })))
    .sort((a, b) => Date.parse(a.bucket.firstAt) - Date.parse(b.bucket.firstAt))
}

export function clock(timeZone: string) {
  const format = (options: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat('en-GB', { timeZone, ...options }).format
  const iso = new Intl.DateTimeFormat('sv-SE', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' }).format
  const time = format({ hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
  const seconds = format({ hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' })
  const short = format({ day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })
  const full = format({ year: 'numeric', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', second: '2-digit', timeZoneName: 'longOffset' })
  const offset = format({ hour: '2-digit', minute: '2-digit', timeZoneName: 'shortOffset' })
  const date = format({ weekday: 'short', day: 'numeric', month: 'short' })
  const weekday = format({ weekday: 'short' })
  // Calendar arithmetic uses UTC as a civil-date counter. Resolve each boundary
  // separately so short days, repeated hours and midnight gaps stay intact.
  function midnight(civil: number) {
    const target = new Date(civil).toISOString().slice(0, 10)
    let low = civil - day
    let high = civil + day
    while (high - low > 60000) {
      const mid = Math.floor((low + high) / 120000) * 60000
      if (iso(mid) < target) low = mid
      else high = mid
    }
    return high
  }
  return { timeZone, iso, time, seconds, short, full, offset, date, weekday, midnight }
}

export type Clock = ReturnType<typeof clock>
export type Period = ReturnType<typeof period>

export function period(c: Clock, focus: number, scale: Scale, hours: number, timelineStart?: number) {
  const civil = Date.parse(c.iso(focus))
  const month = new Date(civil)
  month.setUTCDate(1)
  const shiftMonth = (delta: number) => Date.UTC(month.getUTCFullYear(), month.getUTCMonth() + delta, 1)
  const monday = (d: number) => d - ((new Date(d).getUTCDay() + 6) % 7) * day
  const start = scale === 'month' ? monday(shiftMonth(0)) : scale === 'week' ? monday(civil) : civil
  const length = scale === 'month' ? Math.ceil((shiftMonth(1) - start) / (7 * day)) * 7 : scale === 'week' ? 7 : 1
  const days = Array.from({ length }, (_, i) => c.midnight(start + i * day))
  const from = scale === 'timeline'
    ? timelineStart ?? Math.floor(focus / 60000) * 60000 - Number(c.time(focus).slice(-2)) * 60000
    : days[0]
  const to = scale === 'timeline' ? from + hours * hour : c.midnight(start + length * day)
  const step = (direction: number) => {
    if (scale === 'timeline') return from + direction * hours * hour
    return c.midnight(scale === 'month' ? shiftMonth(direction) : civil + direction * length * day)
  }
  const first = c.iso(from)
  const last = c.iso(to - 1)
  const year = last.slice(0, 4)
  let label = c.date(from)
  if (!first.startsWith(year)) label += ` ${first.slice(0, 4)}`
  if (first !== last) label += ` – ${c.date(to - 1)}`
  label += ` ${year}`
  if (scale === 'month') {
    label = new Intl.DateTimeFormat('en-GB', { timeZone: c.timeZone, month: 'long', year: 'numeric' }).format(focus)
  }
  return { scale, from, to, days, label, previous: step(-1), next: step(1) }
}
