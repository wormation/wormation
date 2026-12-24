import { describe, expect, it } from 'vitest'

import {
  applyRowTableItems,
  buildCsv,
  classifyDbColumnKind,
  clonePanel,
  discoverJsonPaths,
  errorSummary,
  formatCompactAxis,
  isAdditiveSumResult,
  mergedRowTableItems,
  newPanel,
  panelBodyHeightPx,
  panelStarter,
  snapPanelHeightPx,
  snapPanelWidth,
  type PanelQuery,
  type QueryResult,
} from './dashboards'

describe('dashboards helpers', () => {
  it('formats compact axis labels without touching small values', () => {
    expect(formatCompactAxis(42)).toBe('42')
    expect(formatCompactAxis(12500)).toBe('12.5K')
    expect(formatCompactAxis(2_500_000, 'EUR')).toBe('2.5M EUR')
    expect(formatCompactAxis(15_000_000_000)).toBe('15B')
  })

  it('classifies SQL native column types across dialects', () => {
    expect(classifyDbColumnKind('timestamp with time zone')).toBe('timestamp')
    expect(classifyDbColumnKind('datetimeoffset')).toBe('timestamp')
    expect(classifyDbColumnKind('datetime2')).toBe('datetime')
    expect(classifyDbColumnKind('bigint')).toBe('bigint')
    expect(classifyDbColumnKind('numeric(19,4)')).toBe('decimal')
    expect(classifyDbColumnKind('bit')).toBe('boolean')
    expect(classifyDbColumnKind('jsonb')).toBe('json')
    expect(classifyDbColumnKind('nvarchar(255)')).toBe('varchar')
  })

  it('computes exact BigInt donut totals for additive measures', () => {
    const panel = panelStarter('pie')
    panel.query.measures = [{ op: 'sum', column: 'amount' }]
    const result: QueryResult = {
      columns: [
        { key: 'd0', label: 'Status', kind: 'varchar', role: 'dimension' },
        { key: 'm0', label: 'Sum', kind: 'bigint', role: 'measure' },
      ],
      rows: [
        ['paid', '9007199254740993'],
        ['pending', '9007199254740995'],
      ],
      time_zone: 'UTC',
      not_filtered_by_time: true,
      total_rows: 2,
      has_more: false,
      truncated: false,
      executed_at: '2026-12-24T00:00:00Z',
    }
    expect(isAdditiveSumResult(panel, result)).toBe('18014398509481988')
  })

  it('escapes CSV formulas and preserves exact numbers', () => {
    const panel = newPanel('t1')
    const result: QueryResult = {
      columns: [
        { key: 'c0', label: 'Note', kind: 'varchar', role: 'column' },
        { key: 'c1', label: 'Total', kind: 'bigint', role: 'measure' },
      ],
      rows: [
        ['=SUM(A1:A2)', '-5'],
        ['hello, "world"', '9007199254740993'],
      ],
      time_zone: 'UTC',
      not_filtered_by_time: true,
      total_rows: 2,
      has_more: false,
      truncated: false,
      executed_at: '2026-12-24T00:00:00Z',
    }
    const csv = buildCsv(panel, result)
    expect(csv).toContain("'=SUM(A1:A2),-5")
    expect(csv).toContain('"hello, ""world""",9007199254740993')
  })

  it('provides distinct user-facing error summaries and clones cleanly', () => {
    expect(errorSummary('timeout').title).toBe('Query timed out')
    expect(errorSummary('missing_permission').title).toBe('Access restricted')
    expect(errorSummary('no_worker').title).toBe('No worker available')
    const p = panelStarter('line')
    const copy = clonePanel(p)
    copy.title = 'Changed'
    expect(p.title).toBe('Trend over time')
  })

  it('snaps dragged panel widths and pixel heights within bounds', () => {
    expect(snapPanelWidth(2.1)).toBe(3)
    expect(snapPanelWidth(5.3)).toBe(6)
    expect(snapPanelWidth(10.5)).toBe(12)
    expect(snapPanelHeightPx(120)).toBe(180)
    expect(snapPanelHeightPx(1200)).toBe(1000)
    expect(panelBodyHeightPx({ height: 'small' })).toBe(224)
    expect(panelBodyHeightPx({ height: 'medium', height_px: 420 })).toBe(420)
  })

  it('merges and reorders regular and extracted JSON table columns', () => {
    const query: Pick<PanelQuery, 'columns' | 'json_columns'> = {
      columns: ['id', 'created_at'],
      json_columns: [
        { column: 'data', path: 'customer.name', label: 'Customer', position: 2 },
        { column: 'data', path: 'customer.tier', position: 0 },
      ],
    }
    const items = mergedRowTableItems(query)
    expect(items).toEqual([
      { kind: 'json', spec: { column: 'data', path: 'customer.tier', position: 0 } },
      { kind: 'regular', column: 'id' },
      { kind: 'json', spec: { column: 'data', path: 'customer.name', label: 'Customer', position: 2 } },
      { kind: 'regular', column: 'created_at' },
    ])
    // Swap items 2 and 3 (Customer <-> created_at) and write back.
    const next = [...items]
    ;[next[2], next[3]] = [next[3]!, next[2]!]
    applyRowTableItems(query, next)
    expect(query.columns).toEqual(['id', 'created_at'])
    expect(query.json_columns).toEqual([
      { column: 'data', path: 'customer.tier', position: 0 },
      { column: 'data', path: 'customer.name', label: 'Customer', position: 3 },
    ])
  })

  it('discovers nested scalar JSON paths from sample objects and strings', () => {
    const paths = discoverJsonPaths([
      '{"customer":{"name":"Alice","tier":"pro"},"items":[{"price":12.5}]}',
      { 'meta-tag': 'vip', empty: null },
    ])
    expect(paths).toEqual([
      { path: 'customer.name', sample: 'Alice' },
      { path: 'customer.tier', sample: 'pro' },
      { path: 'items[0].price', sample: '12.5' },
      { path: "['meta-tag']", sample: 'vip' },
    ])
  })
})
