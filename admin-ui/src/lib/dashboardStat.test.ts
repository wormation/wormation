import { expect, test } from 'vitest'
import { definitionVersion } from './dashboardExpressions'
import { compareValues, expiryDelay, presentStat } from './dashboardStat'
import { buildCsv, buildJson, emptyDefinition, panelStarter, richTextPanel, type QueryResult } from './dashboards'

const now = Date.parse('2027-01-02T14:00:00Z')
function reading(value: unknown, kind = 'decimal'): QueryResult {
  return {
    columns: [{ label: 'ERP', key: 'value', kind, role: 'measure' }], rows: [[value]],
    time_zone: 'Europe/Berlin', not_filtered_by_time: true, total_rows: 1,
    has_more: false, truncated: false, executed_at: new Date(now).toISOString(),
  }
}

test('typed matches take precedence and thresholds compare before rounding', () => {
  const panel = panelStarter('stat')
  panel.display.decimals = 0
  panel.display.stat = {
    mappings: [{ value: 90, show: { label: 'Exactly ninety' } }],
    base: { label: 'Normal' },
    thresholds: [{ from: 50, show: { label: 'Attention' } }, { from: 90, show: { label: 'High' } }],
  }
  const format = (n: string) => presentStat(panel, reading(n), now)
  expect(format('49.99')).toEqual({ label: '50', detail: 'Normal' })
  expect(format('50').detail).toBe('Attention')
  expect(format('89.99').detail).toBe('Attention')
  expect(format('89.999999999999999999').detail).toBe('Attention')
  expect(format('90').label).toBe('Exactly ninety')
  expect(format('90.000000000000000001').detail).toBe('High')
  expect(compareValues('0.00000009999999999999999999', 1e-7, true)).toBeLessThan(0)
  expect(compareValues('-0.00000009999999999999999999', -1e-7, true)).toBeGreaterThan(0)
  expect(compareValues('-0.0000', 0, true)).toBe(0)
  expect(compareValues('0.00000010000', 1e-7, true)).toBe(0)
  expect(presentStat(panel, reading('90', 'text'), now).label).toBe('Expected a number')
  expect(definitionVersion({ ...emptyDefinition(), panels: [richTextPanel(), panel] })).toBe(5)
})

test('Last value preserves the type for formatting, mappings and data export', () => {
  const panel = panelStarter('stat')
  panel.query.measures = [{ op: 'last', column: 'reading' }]
  panel.display.decimals = 2
  expect(presentStat(panel, reading('00123', 'text'), now).label).toBe('00123')
  expect(presentStat(panel, reading('', 'text'), now).label).toBe('Empty text')
  expect(presentStat(panel, reading('9007199254740993.125'), now).label).toBe('9007199254740993.13')
  expect(presentStat(panel, reading(null), now).label).toBe('No data')
  panel.display.stat = { mappings: [{ value: false, show: { label: 'Off' } }], thresholds: [] }
  const off = reading(false, 'boolean')
  expect(presentStat(panel, off, now).label).toBe('Off')
  expect(JSON.parse(buildJson(off, 0))).toMatchObject({ rows: [[false]] })
  expect(presentStat(panel, reading('false', 'text'), now).label).toBe('false')
})

test('missing, stored null and numeric text stay distinct in the display and exports', () => {
  const panel = panelStarter('stat')
  panel.source = { kind: 'kv_store', selections: [{ key: 'erp.sync' }] }
  panel.display.decimals = 2
  panel.display.stat = { mappings: [], thresholds: [], missing: { label: 'No heartbeat' } }
  const value = reading('00123', 'string')
  value.kv = [{ kind: 'string', state: 'present', updated_at: null, expires_at: new Date(now + 1000).toISOString() }]
  expect(expiryDelay(value, 200)).toBe(800)
  expect(presentStat(panel, value, now).label).toBe('00123')
  value.rows = [['=private()']]
  expect(buildCsv(panel, value)).toContain("'=private()")
  value.rows = [[null]]
  value.kv = [{ kind: 'null', state: 'null', updated_at: null, expires_at: null }]
  expect(presentStat(panel, value, now).label).toBe('No value')
  value.kv = [{ kind: '', state: 'missing', updated_at: null, expires_at: null }]
  expect(presentStat(panel, value, now).label).toBe('No heartbeat')
  expect(buildJson(value, 0)).toContain('"state": "missing"')
  expect(buildCsv(panel, value)).toContain(',missing,')
})

test('structured values stay distinct from matching text and empty text is visible', () => {
  const panel = panelStarter('stat')
  panel.source = { kind: 'kv_store', selections: [{ key: 'example' }] }
  panel.display.stat = {
    mappings: [{ value: '[]', show: { label: 'Text match' } }], thresholds: [],
  }
  const display = (text: string, kind: string) => {
    const result = reading(text, kind)
    result.kv = [{ kind, state: 'present', updated_at: null, expires_at: null }]
    return presentStat(panel, result, now)
  }
  expect(display('[]', 'array')).toMatchObject({ label: '[]', json: true })
  expect(display('[]', 'string').label).toBe('Text match')
  expect(display('', 'string').label).toBe('Empty text')
  expect(display('{"n":9007199254740993}', 'object').label).toBe('{"n":9007199254740993}')
})

test('relative age follows the dashboard zone and refuses ambiguous and nonexistent local readings', () => {
  const panel = panelStarter('stat')
  panel.display.stat = { date_format: 'relative', stale_seconds: 300, mappings: [], thresholds: [] }
  const local = (v: string) => presentStat(panel, reading(v, 'datetime'), now)
  expect(local('2027-01-02T14:55:00').stale).toBe(true)
  expect(local('2027-01-02T14:55:01').stale).toBe(false)
  expect(local('2027-10-31T02:30:00').detail).toContain('Ambiguous')
  expect(local('2027-03-28T02:30:00').detail).toContain('nonexistent')
  expect(presentStat(panel, reading('2027-01-02T13:55:00Z', 'timestamp'), now).stale).toBe(true)
  expect(presentStat(panel, reading('2027-01-02 14:55:00+01', 'timestamp'), now).stale).toBe(true)
  panel.display.stat = { date_format: 'iso', mappings: [], thresholds: [] }
  expect(presentStat(panel, reading('2028-02-29', 'date'), now).label).toBe('2028-02-29')
})
