import type { ExecutionSummary } from '@/gen/wormation/v1/run_pb'

export const statuses = [
  { value: 'succeeded', label: 'Succeeded', color: 'bg-success' },
  { value: 'failed', label: 'Failed', color: 'bg-destructive' },
  { value: 'cancelled', label: 'Cancelled', color: 'bg-muted-foreground' },
  { value: 'queued', label: 'Queued', color: 'bg-primary' },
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
