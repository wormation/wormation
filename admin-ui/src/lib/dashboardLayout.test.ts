import { expect, test } from 'vitest'
import { aloneOnRow, dropPanel } from './dashboardLayout'
import { panelStarter, richTextPanel } from './dashboards'

test('drop on either side of an isolated panel leaves the next row separate', () => {
  for (const side of ['left', 'right'] as const) {
    const target = { ...richTextPanel(), width: 4 as const, row_id: crypto.randomUUID() }
    const moved = panelStarter('stat')
    moved.width = 3
    const next = panelStarter('line')
    const panels = [target, moved, next]
    expect(aloneOnRow(panels, 0)).toBe(true)
    dropPanel(panels, 1, { kind: 'beside', side, index: 0, row: [0] })
    expect(panels).toEqual(side === 'left' ? [moved, target, next] : [target, moved, next])
    expect(moved.row_id).toBe(target.row_id)
    expect(aloneOnRow(panels, 0)).toBe(false)
    expect(next.row_id).toBeUndefined()
    expect(moved.width).toBe(3)
  }
})

test('keep a pair together when the remaining columns cannot fit both', () => {
  const first = panelStarter('bar')
  const second = panelStarter('line')
  const last = panelStarter('stat')
  first.width = second.width = 6
  last.width = 2
  const panels = [first, second, last]
  dropPanel(panels, 2, { kind: 'beside', side: 'right', index: 1, row: [0, 1] })
  expect(second.row_id).toBeTruthy()
  expect(last.row_id).toBe(second.row_id)
  expect(first.row_id).toBeUndefined()
})

test('preserve the destination row when an earlier panel moves down', () => {
  const panels = Array.from({ length: 4 }, () => panelStarter('bar'))
  for (const p of panels) p.width = 4
  const [moved, previous, target, next] = panels
  dropPanel(panels, 0, { kind: 'beside', side: 'right', index: 2, row: [2, 3] })
  expect(panels).toEqual([previous, target, moved, next])
  expect(previous?.row_id).toBeUndefined()
  expect(target?.row_id).toBeTruthy()
  expect(moved?.row_id).toBe(target?.row_id)
  expect(next?.row_id).toBe(target?.row_id)
})
