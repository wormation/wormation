import { describe, expect, it } from 'vitest'
import { hierarchyRows, plotWarning } from '@/components/dashboards/groupedCharts'

import {
  applyRowTableItems,
  buildCsv,
  buildJson,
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
  selectableBuckets,
  statValue,
  snapPanelHeightPx,
  snapPanelWidth,
  type PanelQuery,
  type QueryResult,
} from './dashboards'

describe('dashboards helpers', () => {
  const result: QueryResult = {
    columns: [{ key: 'm0', kind: 'decimal', label: 'Total', role: 'measure', source_column: 'private' }],
    rows: [['-9007199254740993.125']], query_id: 'private',
    time_zone: 'UTC', not_filtered_by_time: true, total_rows: 1, has_more: false, truncated: false,
    executed_at: '2026-12-24T00:00:00Z',
  }

  it('keeps exact tree leaves and distinct paths, including empty categories', () => {
    const groups: QueryResult = {
      ...result,
      columns: [
        { key: 'd0', label: 'Country', role: 'dimension', kind: 'text' },
        { key: 'd1', label: 'Channel', role: 'dimension', kind: 'text' },
        ...result.columns,
      ],
      rows: [['IT', null, '9007199254740993.99'], ['IT', '(empty)', '2'], ['ES', null, '3']],
    }
    const roots = hierarchyRows(groups, 'EUR')
    expect(roots).toHaveLength(2)
    expect(roots[0]?.children).toHaveLength(2)
    expect(roots[0]?.children?.[0]?.exact).toBe('9007199254740993.99 EUR')
    expect(roots[0]?.value).toBeUndefined()
    expect(roots[1]?.children?.[0]?.exact).toBe('3 EUR')
  })

  it('explains unavailable numeric plots without changing exported rows', () => {
    const funnel = panelStarter('funnel')
    expect(plotWarning(funnel, { ...result, rows: [['stage', '-1']] })).toContain('nonnegative')
    expect(plotWarning(funnel, { ...result, rows: [['stage', '0']] })).toContain('zero')
    expect(plotWarning(panelStarter('gauge'), { ...result, rows: [[null]] })).toBe('No data')
    expect(plotWarning(panelStarter('radar'), { ...result, rows: [['A', '-1', '0', '2']] })).toBeUndefined()
  })

  it('rounds single values only for display and distinguishes null from zero', () => {
    const stat = panelStarter('stat')
    stat.display.decimals = 2
    stat.display.unit = 'EUR'
    expect(statValue(stat, result)).toBe('-9007199254740993.13 EUR')
    expect(statValue(stat, { ...result, rows: [[null]] })).toBe('No data')
    expect(statValue(stat, { ...result, rows: [['0']] })).toBe('0.00 EUR')
    expect(buildCsv(stat, result)).toContain('-9007199254740993.125 EUR')
    expect(buildJson(result, 0)).toContain('"-9007199254740993.125"')
  })

  it('exports only result data and preserves duplicate labels, nulls and structured cells', () => {
    const sample: QueryResult = {
      ...result, truncated: true, has_more: true,
      columns: ['a', 'b'].map((key) => ({ key, label: '=Total', kind: 'json', role: 'column' })),
      rows: [[null, { city: 'Köln' }], ['x\ny', '@formula']],
    }
    const json = buildJson(sample, 2)
    expect(json).not.toContain('private')
    expect(JSON.parse(json)).toMatchObject({ rows: sample.rows, page: 2, truncated: true, has_more: true, columns: sample.columns.map(({ key, label, kind }) => ({ key, label, kind })) })
    expect(buildCsv(newPanel(), sample)).toBe(`'=Total,'=Total\r\n,"{""city"":""Köln""}"\r\n"x\ny",'@formula`)
    expect(buildCsv(newPanel(), { ...sample, rows: [] })).toBe(`'=Total,'=Total`)
    expect(buildJson(result, 0)).not.toContain('private')
  })

  it('requires continuous server bounds even with repeated local hours', () => {
    const start = '2026-10-25T00:00:00.123456Z'
    const mid = '2026-10-25T01:00:00Z'
    const end = '2026-10-25T02:00:00Z'
    const bounds = [{ start, end: mid }, { start: mid, end }]
    const filtered: QueryResult = {
      ...result, rows: [['02:00'], ['02:00']], time_zone: 'Europe/Berlin', not_filtered_by_time: false,
      resolved_range: { start, end, time_zone: 'Europe/Berlin', start_date: '2026-10-25', end_date_exclusive: '2026-10-26' },
      bucket_bounds: bounds,
    }
    expect(selectableBuckets(filtered)).toEqual(bounds)
    expect(selectableBuckets({ ...filtered, bucket_bounds: undefined })).toEqual([])
    expect(selectableBuckets({ ...filtered, bucket_bounds: [{ start, end }, { start: mid, end }] })).toEqual([])
    expect(selectableBuckets({ ...filtered, not_filtered_by_time: true })).toEqual([])
  })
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
    expect(snapPanelWidth(-1)).toBe(1)
    expect(snapPanelWidth(2.1)).toBe(2)
    expect(snapPanelWidth(5.3)).toBe(6)
    expect(snapPanelWidth(10.5)).toBe(12)
    expect(snapPanelHeightPx(120)).toBe(128)
    expect(snapPanelHeightPx(20)).toBe(80)
    expect(panelBodyHeightPx({ height: 'compact' })).toBe(80)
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
