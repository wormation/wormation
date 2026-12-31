import type { ExecutionSummary } from '@/gen/wormation/v1/run_pb'

export const statuses = [
  { value: 'succeeded', label: 'Succeeded', color: 'bg-success' },
  { value: 'failed', label: 'Failed', color: 'bg-destructive' },
  { value: 'cancelled', label: 'Cancelled', color: 'bg-muted-foreground' },
  { value: 'queued', label: 'Queued', color: 'bg-(--chart-4)' },
  { value: 'running', label: 'Running', color: 'bg-info' },
  { value: 'waiting', label: 'Waiting', color: 'bg-warning' },
] as const

export function rate(value?: number) {
  return value === undefined ? '—' : `${(value * 100).toFixed(1)}%`
}

export function change(value?: number) {
  if (value === undefined) return ''
  const magnitude = Math.abs(value).toFixed(1)
  return magnitude === '0.0' ? '0.0 pp' : `${value > 0 ? '+' : '-'}${magnitude} pp`
}

export function utc(time: string) {
  return new Date(time).toISOString().slice(0, 19).replace('T', ' ')
}

export function explain(summary: ExecutionSummary, from: string, to: string) {
  const prior = summary.comparison
  if (!prior) return 'Upgrade the server to see execution statistics.'
  const delta = change(prior.deltaPp)
  const direction = delta === '0.0 pp' ? 'Unchanged to one decimal place.'
    : `${delta.startsWith('+') ? 'Up' : 'Down'} ${delta.slice(1, -3)} percentage points.`
  const previous = prior.failed === undefined ? '' : `${prior.failed} failures, ${prior.succeeded} successes (${rate(prior.failureRate)} failed).`
  return `${utc(from)} – ${utc(to)} UTC: ${summary.failed} failures, ${summary.succeeded} successes (${rate(summary.failureRate)} failed). Previous period (${utc(prior.from)} – ${utc(prior.to)} UTC): ${previous} ${prior.unavailableReason || direction}`
}

const longDay = new Intl.DateTimeFormat(undefined, { weekday: 'long', day: 'numeric', month: 'long' })
const longDayWithYear = new Intl.DateTimeFormat(undefined, { weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' })

/** Splits rows into runs of the same local calendar day, keeping their order. */
export function groupByDay<T extends { createdAt: string }>(rows: T[], now = new Date()) {
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1).toDateString()
  const groups: { key: string; label: string; rows: T[] }[] = []
  for (const row of rows) {
    const date = new Date(row.createdAt)
    const key = date.toDateString()
    const last = groups.at(-1)
    if (last?.key === key) {
      last.rows.push(row)
      continue
    }
    const label = !Number.isFinite(date.getTime()) ? 'Unknown date'
      : key === now.toDateString() ? 'Today'
        : key === yesterday ? 'Yesterday'
          : (date.getFullYear() === now.getFullYear() ? longDay : longDayWithYear).format(date)
    groups.push({ key, label, rows: [row] })
  }
  return groups
}
