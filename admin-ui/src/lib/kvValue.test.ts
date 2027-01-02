import { expect, it } from 'vitest'
import { encodeKvValue, kvPreviewIssue, kvType } from './kvValue'

it('preserves explicit types and checks the actual expression result', () => {
  expect(kvType('string')).toBe('text')
  expect(encodeKvValue('text', '00123')).toBe('"00123"')
  expect(encodeKvValue('number', '0')).toBe('0')
  expect(encodeKvValue('boolean', 'false')).toBe('false')
  expect(encodeKvValue('object', '[]')).toBeUndefined()
  expect(encodeKvValue('null', 'anything')).toBe('null')
  expect(kvPreviewIssue('number', '3')).toBe('Expected Number, received Text.')
  expect(kvPreviewIssue('number', 3)).toBe('')
  expect(kvPreviewIssue('auto', null)).toBe('')
})

it('preserves the local day and fractional time without accepting offsets', () => {
  expect(encodeKvValue('date', '2028-02-29')).toBe('"2028-02-29"')
  expect(encodeKvValue('date', '2027-02-29')).toBeUndefined()
  expect(encodeKvValue('datetime', '2028-02-29T23:59:59.123456')).toBe('"2028-02-29T23:59:59.123456"')
  for (const time of ['24:00', '09:30:00Z', '12:00:00+02:00', '11:45:00.1234567']) {
    expect(encodeKvValue('datetime', `2028-02-29T${time}`)).toBeUndefined()
  }
})
