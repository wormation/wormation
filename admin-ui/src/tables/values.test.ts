import { expect, test } from 'vitest'
import { contactAction, durationLabel, encodeValue, Kind } from './values'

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
