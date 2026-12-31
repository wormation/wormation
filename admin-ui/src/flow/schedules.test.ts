import { create } from '@bufbuild/protobuf'
import { mount } from '@vue/test-utils'
import { expect, it } from 'vitest'
import { PublishedScheduleSchema } from '@/gen/wormation/v1/flow_pb'
import ScheduleCalendar from './ScheduleCalendar.vue'
import { busiest, calendarGrid, groupStarts } from './scheduleCalendar'
import { clock, entries, hour, period, recurrence } from './schedules'

it('resolves local dates independently across both Berlin daylight saving boundaries', () => {
  const c = clock('Europe/Berlin')
  for (const [at, hours] of [['2027-03-28', 23], ['2027-10-31', 25]] as const) {
    const p = period(c, Date.parse(`${at}T12:00Z`), 'day', 12)
    expect(p.to - p.from).toBe(hours * hour)
    expect(c.iso(p.from)).toBe(at)
    expect(c.time(p.from)).toBe('00:00')
    expect(c.time(p.to)).toBe('00:00')
    expect(p.next).toBe(p.to)
  }
  const first = Date.parse('2027-10-31T00:15Z')
  expect(c.time(first)).toBe(c.time(first + hour))
  expect(c.offset(first)).not.toBe(c.offset(first + hour))
})

it('starts on Monday, steps across years and aligns fractional-offset time zones', () => {
  const c = clock('Asia/Kathmandu')
  const at = Date.parse('2026-12-31T13:32Z')
  const week = period(c, at, 'week', 12)
  expect(c.iso(week.from)).toBe('2026-12-28')
  expect(c.iso(week.to)).toBe('2027-01-04')
  expect(week.label).toContain('2026 – Sun 3 Jan 2027')
  expect(c.iso(period(c, at, 'month', 12).next)).toBe('2027-01-01')
  for (const hours of [1, 6, 12, 24]) {
    const p = period(c, at, 'timeline', hours)
    expect(c.time(p.from)).toBe('19:00')
    expect(p.to - p.from).toBe(hours * hour)
  }
})

it('places both occurrences of a repeated hour in distinct calendar slots with offsets', async () => {
  const c = clock('Europe/Berlin')
  const focus = Date.parse('2027-10-31T00:00Z')
  const rows = [focus, focus + hour].map((at, i) => create(PublishedScheduleSchema, {
    nodeId: `clock${i}`, starts: [{ firstAt: new Date(at).toISOString(), count: 1 }],
  }))
  const view = mount(ScheduleCalendar, { props: {
    clock: c, period: period(c, focus, 'day', 12), entries: entries(rows), now: focus - hour, focus,
  } })
  expect(view.text()).toContain(c.offset(focus))
  expect(view.text()).toContain(c.offset(focus + hour))
  expect(view.get('aside').text()).toContain('clock0')
  await view.setProps({ selected: focus + hour })
  expect(view.get('aside').text()).toContain('clock1')
  expect(view.get('aside').text()).not.toContain('clock0')
  view.unmount()
})

it('compares volume and distinct schedules, without assuming shared hours mean simultaneous starts', () => {
  const c = clock('UTC')
  const at = Date.parse('2035-01-02T08:00:00Z')
  const rows = [0, 60, 60, 80].map((minutes, i) => create(PublishedScheduleSchema, {
    flowId: `f${i}`, nodeId: 'clock', starts: [{
      firstAt: new Date(at + minutes * 60000).toISOString(), count: i === 0 ? 100 : 1,
    }],
  }))
  const grid = calendarGrid(period(c, at, 'week', 12), c, entries(rows))
  const slots = grid.cells.flatMap(cell => cell ? [cell] : [])
  expect(busiest(slots, 'starts')).toMatchObject({ at, label: '100+', schedules: 1 })
  const peak = busiest(slots, 'schedules')
  expect(peak).toMatchObject({ at: at + hour, label: '3', schedules: 3 })
  expect(groupStarts(peak?.items ?? []).map(group => group.entries.length)).toEqual([2, 1])
  expect(slots.find(cell => cell.at === at - hour)).toMatchObject({ starts: 0, schedules: 0 })
  expect(grid.days[1]).toMatchObject({ label: '103+', schedules: 4 })
})

it('preserves the missing local hour without moving later starts to another row', () => {
  const c = clock('Europe/Berlin')
  const focus = Date.parse('2027-03-28T01:00Z')
  const row = create(PublishedScheduleSchema, { starts: [{ firstAt: new Date(focus).toISOString(), count: 1 }] })
  const grid = calendarGrid(period(c, focus, 'week', 12), c, entries([row]))
  expect(grid.cells[2 * 7 + 6]).toBeUndefined()
  expect(grid.cells[3 * 7 + 6]).toMatchObject({ at: focus, starts: 1 })
  const day = calendarGrid(period(c, focus, 'day', 12), c, entries([row]))
  expect(day.cells.slice(8, 12)).toEqual([undefined, undefined, undefined, undefined])
  expect(day.cells[12]).toMatchObject({ at: focus, starts: 1 })
})

it('keeps quarter hours aligned when the local clock jumps by half an hour', () => {
  const c = clock('Australia/Lord_Howe')
  const focus = Date.parse('2027-10-02T15:30Z')
  const grid = calendarGrid(period(c, focus, 'day', 12), c, [])
  expect(grid.cells.slice(8, 10)).toEqual([undefined, undefined])
  expect(grid.cells[10]?.at).toBe(focus)
  expect(grid.cells[12]?.at).toBe(focus + hour / 2)
})

it('highlights occasional triggers in Month without repeating a daily trigger on every date', () => {
  const c = clock('UTC')
  const focus = Date.parse('2035-01-02T00:00Z')
  const p = period(c, focus, 'month', 12)
  const bucket = (at: number) => ({ firstAt: new Date(at).toISOString(), count: 1 })
  const rows = [
    create(PublishedScheduleSchema, { nodeId: 'daily', starts: p.days.map(bucket) }),
    create(PublishedScheduleSchema, { nodeId: 'invoice', starts: [bucket(focus + hour)] }),
  ]
  const view = mount(ScheduleCalendar, { props: {
    clock: c, period: p, entries: entries(rows), now: p.from, focus,
  } })
  expect(view.get('.matrix').text()).not.toContain('daily')
  expect(view.get('.slot[aria-pressed=true]').text()).toContain('invoice')
  expect(view.get('aside').text()).toContain('daily')
  view.unmount()
})

it('distinguishes an interval affected by retention from a quiet one', () => {
  const c = clock('UTC')
  const at = Date.parse('2026-03-04T00:00:00Z')
  const view = mount(ScheduleCalendar, { props: {
    clock: c, period: period(c, at, 'day', 12), entries: [], now: at + hour, focus: at,
    history: true, incomplete: new Set([at]),
  } })
  const cells = view.findAll('.slot')
  expect(cells[0].text()).toBe('?')
  expect(cells[0].attributes('aria-label')).toContain('History incomplete')
  expect(cells[1].text()).toBe('–')
  view.unmount()
})

it('keeps advanced cron text and coincident starts on separate nodes', () => {
  const rows = ['a', 'b'].map(nodeId => create(PublishedScheduleSchema, {
    nodeId, expression: '5 */20 * * * *', timezone: 'UTC', starts: [{ firstAt: '2027-01-01T00:00:05Z', count: 1 }],
  }))
  expect(entries(rows).map(s => s.row.nodeId)).toEqual(['a', 'b'])
  expect(recurrence(rows[0])).toBe('5 */20 * * * * · UTC')
})
