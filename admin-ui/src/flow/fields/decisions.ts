import type { Config } from '../schema'

export type Kind = 'predicate' | 'choice' | 'score'
type Entry = { description?: string }
type Option = Entry & { value: string }
type Level = Entry & { label: string }
export type Question = { name: string; instructions: string } & (
  { type: 'predicate' } | { type: 'choice'; options: Option[] } | { type: 'score'; levels: Level[] }
)

function row(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v)
}
function entry(v: unknown): v is Record<string, unknown> & Entry {
  return row(v) && (v.description === undefined || typeof v.description === 'string')
}
function question(v: unknown): v is Question {
  if (!row(v) || typeof v.name !== 'string' || typeof v.instructions !== 'string') return false
  if (v.type === 'choice')
    return Array.isArray(v.options) && v.options.every((o) => entry(o) && typeof o.value === 'string')
  if (v.type === 'score')
    return Array.isArray(v.levels) && v.levels.every((l) => entry(l) && typeof l.label === 'string')
  return v.type === 'predicate'
}
export function questions(config: Config): Question[] | undefined {
  const list: unknown = config.questions ?? []
  return Array.isArray(list) && list.every(question) ? list : undefined
}
export function routedValues(config: Config): string[] {
  const q = questions(config)?.find((q) => q.name === config.routeBy)
  return q?.type === 'choice' ? q.options.map((o) => o.value) : []
}

/** Match existing numbered connections to their values during a move or deletion.
 * A simple rename keeps the same index. The server supplies the actual port list. */
export function remapDecision(before: Config, after: Config) {
  const old = routedValues(before)
  const next = routedValues(after)
  const reordered = old.length === next.length && old.every((value) => next.includes(value))
  const routingChanged =
    Boolean(before.routeBy) !== Boolean(after.routeBy) ||
    (before.routeBy !== after.routeBy && questions(after)?.some((q) => q.name === before.routeBy))
  return (key: string): string | undefined => {
    if (key === 'error') return key
    // Keep connections over an empty intermediate keystroke during a rename.
    if (after.routeBy === '!' || before.routeBy === '!' && after.routeBy) return key
    if (routingChanged || String(after.routeBy ?? '').startsWith('!')) return
    if (key === 'uncertain' && !after.uncertainOutput) return
    if (!/^\d+$/.test(key) || (next.length >= old.length && !reordered)) return key
    const index = next.indexOf(old[Number(key)])
    if (index >= 0) return String(index)
  }
}

export function problem(q: Question, list: Question[]) {
  if (!/^[a-z][a-z0-9_]{0,63}$/i.test(q.name) || list.filter((x) => x.name === q.name).length !== 1)
    return 'Use a unique name starting with a letter, up to 64 letters, digits or underscores.'
  if (!q.instructions.trim()) return 'Enter instructions.'
  if (q.type === 'predicate') return
  const names = q.type === 'choice' ? q.options.map((o) => o.value) : q.levels.map((l) => l.label)
  const limit = q.type === 'choice' ? 50 : 10
  if (
    names.length < 2 ||
    names.length > limit ||
    new Set(names).size !== names.length ||
    names.some((n) => !n.trim() || n.includes('{{'))
  )
    return `Enter 2–${limit} unique ${q.type === 'choice' ? 'values' : 'labels'} without expressions.`
}
