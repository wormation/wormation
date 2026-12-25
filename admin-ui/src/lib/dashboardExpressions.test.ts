import { expect, test } from 'vitest'

import {
  datePartExpression, definitionVersion, expressionColumns, mapExpressionColumns, refreshExpressionNames,
} from './dashboardExpressions'
import { emptyDefinition, formatExactValue, panelStarter, richTextPanel, type Dimension } from './dashboards'

const columns = [{ id: 'a', name: 'Placed', kind: 'timestamp' }, { id: 'b', name: 'Order "total"', kind: 'int' }]

test('maps every way to write a column name', () => {
  expect(expressionColumns(String.raw`{{ $json.Größe + $json["Order \"total\""] + $json['it\'s'] + $json.Größe }}`))
    .toEqual(['Größe', 'Order "total"', "it's"])
  expect(datePartExpression('Order "total"', '%H')).toBe(String.raw`{{ $json["Order \"total\""].formatDate("%H") }}`)
  expect(mapExpressionColumns('{{ $json.Placed ?? $json.gone }}', columns)).toEqual({ Placed: 'a' })
})

test('keeps saved IDs until that column is replaced', () => {
  expect(mapExpressionColumns('{{ $json.Old }}', columns, { Old: 'a' })).toEqual({ Old: 'a' })
  expect(mapExpressionColumns('{{ $json.Placed }}', columns, { Placed: 'deleted' })).toEqual({ Placed: 'a' })
  expect(mapExpressionColumns('{{ $json.Old }}', columns, { Old: 'deleted' })).toEqual({ Old: 'deleted' })
})

test('shows current names after a rename, including swapped names', () => {
  const dim: Dimension = {
    column: '', kind: 'expression', expression: '{{ $json.x + $json.y }}', columns: { x: '1', y: '2' }, label: 'Sum',
  }
  expect(refreshExpressionNames(dim, [{ id: '1', name: 'y', kind: 'int' }, { id: '2', name: 'x', kind: 'int' }]))
    .toEqual({ ...dim, expression: '{{ $json.y + $json.x }}', columns: { y: '1', x: '2' } })
  expect(refreshExpressionNames(dim, [])).toBe(dim)
})

test('raises the definition version only for features that need it', () => {
  const bar = panelStarter('bar')
  expect(definitionVersion({ ...emptyDefinition(), panels: [bar] })).toBe(1)
  expect(definitionVersion({ ...emptyDefinition(), panels: [panelStarter('gauge')] })).toBe(2)
  bar.query.dimensions = [{ column: '', kind: 'expression', expression: '{{ $json.a }}' }]
  expect(definitionVersion({ ...emptyDefinition(), panels: [bar] })).toBe(3)
  expect(definitionVersion({ ...emptyDefinition(), version: 3 })).toBe(3)
  expect(definitionVersion({ ...emptyDefinition(), panels: [bar, richTextPanel()] })).toBe(4)
  expect(definitionVersion({ ...emptyDefinition(), version: 4, panels: [bar] })).toBe(4)
})

test('names empty expression groups in tables', () => {
  const col = { key: 'd0', label: 'Size', role: 'dimension', kind: 'varchar' }
  expect(formatExactValue(null, col as never)).toBe('(empty)')
  expect(formatExactValue('false', col as never)).toBe('false')
})
