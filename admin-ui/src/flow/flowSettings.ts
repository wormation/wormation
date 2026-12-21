import type { FlowSettings } from '@/gen/wormation/v1/flow_pb'

export const timeoutUnits = [
  { value: 'ms', label: 'Milliseconds', factor: 1 },
  { value: 's', label: 'Seconds', factor: 1000 },
  { value: 'min', label: 'Minutes', factor: 60_000 },
  { value: 'h', label: 'Hours', factor: 3_600_000 },
]
const MAX_TIMEOUT_MS = 86_400_000

/** Splits a stored timeout into the largest unit that shows it as a whole number. */
export function splitTimeout(ms: number) {
  if (!ms) return { amount: '', unit: 'min' }
  const unit = [...timeoutUnits].reverse().find(({ factor }) => ms % factor === 0)
  return unit ? { amount: String(ms / unit.factor), unit: unit.value } : { amount: String(ms), unit: 'ms' }
}

/** Returns milliseconds, 0 for no limit, or undefined when the entry is invalid. */
export function joinTimeout(amount: string, unit: string) {
  const text = amount.trim()
  if (!text) return 0
  if (!/^\d+(\.\d+)?$/.test(text)) return undefined
  const exact = Number(text) * (timeoutUnits.find(({ value }) => value === unit)?.factor ?? Number.NaN)
  const ms = Math.round(exact)
  return Math.abs(exact - ms) < 1e-6 && ms <= MAX_TIMEOUT_MS ? ms : undefined
}

/** Returns a whole number up to 10,000, 0 for no limit, or undefined when the entry is invalid. */
export function parseConcurrency(entry: string) {
  const text = entry.trim()
  if (!text) return 0
  return /^\d+$/.test(text) && Number(text) <= 10_000 ? Number(text) : undefined
}

/** Mirrors AdmissionKeyPath in crates/db. An empty path turns keyed ordering off. */
export function validKeyPath(entry: string) {
  const path = entry.trim()
  return !path || (path.length <= 256 && path.split('.').length <= 16
    && path.split('.').every((segment) => /^[A-Za-z0-9_-]+$/.test(segment)))
}

export type Section = 'general' | 'runs' | 'history'
const sectionFields: Record<Section, (keyof FlowSettings)[]> = {
  general: ['tags', 'timezone'],
  runs: ['environment', 'errorFlowId', 'timeoutMs', 'maxConcurrentRuns', 'admissionKeyPath', 'parallelNodes'],
  history: ['dataPolicy'],
}

// The server stores tags sorted, so their order is never an edit.
const comparable = (settings: FlowSettings, field: keyof FlowSettings) =>
  JSON.stringify(field === 'tags' ? [...settings.tags].sort() : settings[field])

export function changedSections(before: FlowSettings, after: FlowSettings) {
  const changed = new Set<Section>()
  for (const section of ['general', 'runs', 'history'] as const) {
    if (sectionFields[section].some((field) => comparable(before, field) !== comparable(after, field))) changed.add(section)
  }
  return changed
}
