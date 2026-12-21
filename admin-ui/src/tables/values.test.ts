import { expect, test } from 'vitest'
import { contactAction, Kind } from './values'

test('contact actions recheck untrusted values and keep mailbox characters out of headers', () => {
  for (const value of ['javascript:alert(1)', '//host', 'https://user@host', 'https://host:99999', 'https://host\\bad', 'https://\nexample.org']) {
    expect(contactAction(Kind.URL, value)).toBeUndefined()
  }
  expect(contactAction(Kind.EMAIL, 'x?cc=foo@example.org')?.href).toBe('mailto:x%3Fcc%3Dfoo@example.org')
  expect(contactAction(Kind.EMAIL, 'x@example.org?cc=foo')).toBeUndefined()
  expect(contactAction(Kind.PHONE, '123;ext=456')).toBeUndefined()
  expect(contactAction(Kind.PHONE, '+00 (123) 4-5')?.href).toBe('tel:+0012345')
})
