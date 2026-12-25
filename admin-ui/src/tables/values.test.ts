import { expect, test } from 'vitest'
import { create } from '@bufbuild/protobuf'
import { InternalColumnSpecSchema } from '@/gen/wormation/v1/table_pb'
import { collectionEntries, collectionIssue, contactAction, durationLabel, encodeValue, filterTakesValue, Kind, Op, tableFilterOptions } from './values'

test('collection operands and previews preserve arrays and distinguish membership from empty cells', () => {
  const spec = create(InternalColumnSpecSchema, { kind: Kind.TAGS })
  expect(collectionIssue(spec, [])).toBe('')
  expect(collectionIssue(spec, [], true)).toContain('at least one')
  expect(collectionIssue(spec, ['x', ' X '])).toBe('')
  expect(collectionIssue(spec, [' x ', 'x'])).toContain('Duplicate')
  expect(collectionIssue(spec, '[1]')).toContain('array')
  expect(collectionIssue(spec, ['x', null])).toContain('array')
  const encoded = JSON.stringify(['a,b', 'quote"', '{braces}'])
  expect(encodeValue(encoded, spec.kind)).toBe(encoded)
  expect(collectionEntries(spec, encoded).map(entry => entry.label)).toEqual(JSON.parse(encoded))
  for (const kind of [Kind.MULTI_SELECT, Kind.TAGS]) {
    expect(tableFilterOptions(kind).map(option => Number(option.value))).toEqual([
      Op.EMPTY, Op.NOT_EMPTY, Op.CONTAINS_ANY, Op.CONTAINS_ALL, Op.CONTAINS_NONE,
    ])
  }
})

test('text columns offer negated filters', () => {
  const labels = tableFilterOptions(Kind.TEXT).map(option => option.label)
  for (const label of ['Not equals', 'Not contains', 'Not starts with', 'Not ends with']) expect(labels).toContain(label)
  const numeric = tableFilterOptions(Kind.INT).map(option => Number(option.value))
  expect(numeric).toContain(Op.NOT_EQUAL)
  expect(numeric).not.toContain(Op.NOT_CONTAINS)
  for (const op of [Op.NOT_EQUAL, Op.NOT_CONTAINS, Op.NOT_STARTS_WITH, Op.NOT_ENDS_WITH]) expect(filterTakesValue(op)).toBe(true)
})

test('exact quantities remain strings and elapsed hours never wrap', () => {
  const decimal = '123456789012345678901234567890123456.78'
  expect(encodeValue(decimal, Kind.DECIMAL)).toBe(`"${decimal}"`)
  expect(durationLabel('90061005')).toBe('25:01:01.005')
  expect(durationLabel('9223372036854775807')).toBe('2562047788015:12:55.807')
  expect(durationLabel('0')).toBe('00:00:00.000')
})

test('contact actions recheck untrusted values and keep mailbox characters out of headers', () => {
  for (const value of ['javascript:alert(1)', '//host', 'https://user@host', 'https://host:99999', 'https://host\\bad', 'https://\nexample.org']) {
    expect(contactAction(Kind.URL, value)).toBeUndefined()
  }
  expect(contactAction(Kind.EMAIL, 'x?cc=foo@example.org')?.href).toBe('mailto:x%3Fcc%3Dfoo@example.org')
  expect(contactAction(Kind.EMAIL, 'x@example.org?cc=foo')).toBeUndefined()
  expect(contactAction(Kind.PHONE, '123;ext=456')).toBeUndefined()
  expect(contactAction(Kind.PHONE, '+00 (123) 4-5')?.href).toBe('tel:+0012345')
})
