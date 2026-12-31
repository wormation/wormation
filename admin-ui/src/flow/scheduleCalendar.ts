import { hour, recorded, type Clock, type Entry, type Period } from './schedules'

export type Measure = 'starts' | 'schedules'

export function activity(items: Entry[]) {
  const starts = items.reduce((sum, { bucket }) => sum + bucket.count, 0)
  const capped = items.some(({ bucket }) => !recorded(bucket) && bucket.count >= 100)
  const runs = items.reduce((sum, { bucket }) => sum + (recorded(bucket) ? bucket.count : 0), 0)
  const failed = items.reduce((sum, { bucket }) => sum + (bucket.outcomes.failed ?? 0), 0)
  const schedules = new Set(items.map(({ row }) => row)).size
  return { starts, capped, schedules, runs, failed, upcoming: starts - runs, label: `${starts}${capped ? '+' : ''}` }
}

export function calendarGrid(period: Period, clock: Clock, entries: Entry[]) {
  const month = period.scale === 'month'
  const day = period.scale === 'day'
  const step = day ? hour / 4 : hour
  const columns = day ? 4 : 7
  const byTime = new Map<number, Entry[]>()
  const byDate = new Map<string, Entry[]>()
  const dates = period.days.map(clock.iso)
  for (const entry of entries) {
    const instant = Date.parse(entry.bucket.firstAt)
    if (instant < period.from || instant >= period.to) continue
    const date = clock.iso(instant)
    const daily = byDate.get(date) ?? []
    daily.push(entry)
    byDate.set(date, daily)
    if (month) continue
    const at = period.from + Math.floor((instant - period.from) / step) * step
    const items = byTime.get(at) ?? []
    items.push(entry)
    byTime.set(at, items)
  }
  const days = period.days.map((at, index) => {
    const date = dates[index]
    const items = byDate.get(date) ?? []
    const until = period.days[index + 1] ?? period.to
    return { at, date, items, until, ...activity(items) }
  })
  if (month) return { days, columns, labels: [], cells: days }

  // Place server buckets by instant first. Separate repeated hours and
  // keep a gap in the weekday column where local time skips an hour.
  const rows = new Map<string, Map<number, number>>()
  if (day) {
    for (let h = 0; h < 24; h++) rows.set(`${String(h).padStart(2, '0')}:00`, new Map())
  }
  for (let at = period.from; at < period.to; at += step) {
    const local = clock.time(at)
    const time = day ? `${local.slice(0, 2)}:00` : local
    const col = day ? Number(local.slice(-2)) / 15 : dates.indexOf(clock.iso(at))
    const key = rows.get(time)?.has(col) ? `${time}:repeat` : time
    const row = rows.get(key) ?? new Map<number, number>()
    row.set(col, at)
    rows.set(key, row)
  }
  const labels: string[] = []
  const cells: (typeof days[number] | undefined)[] = []
  for (const [key, row] of [...rows].sort(([a], [b]) => a.localeCompare(b))) {
    const time = key.slice(0, 5)
    const first = row.values().next().value
    labels.push(first !== undefined && rows.has(`${time}:repeat`) ? clock.offset(first) : time)
    for (let col = 0; col < columns; col++) {
      const at = row.get(col)
      if (at === undefined) {
        cells.push(undefined)
        continue
      }
      const items = byTime.get(at) ?? []
      const until = Math.min(period.to, at + step)
      cells.push({ at, until, date: clock.iso(at), items, ...activity(items) })
    }
  }
  return { days, columns, labels, cells }
}

export type Slot = ReturnType<typeof calendarGrid>['days'][number]

export function busiest(cells: Slot[], metric: Measure) {
  let peak: Slot | undefined
  for (const cell of cells) {
    if (cell[metric] > (peak?.[metric] ?? 0)) peak = cell
  }
  return peak
}

// Only bucket first_at values are known instants. Sharing a calendar cell
// alone says nothing about whether two triggers start at the same time.
export function groupStarts(items: Entry[]) {
  const groups = new Map<number, Entry[]>()
  for (const item of items) {
    const at = Date.parse(item.bucket.firstAt)
    const group = groups.get(at) ?? []
    group.push(item)
    groups.set(at, group)
  }
  return [...groups].map(([at, entries]) => ({ at, entries }))
}
