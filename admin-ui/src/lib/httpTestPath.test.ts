import { describe, expect, it } from 'vitest'
import { httpTestPath } from './httpTestPath'

describe('HTTP credential test endpoint', () => {
  const origin = 'https://api.example.com'

  it.each([
    ['', ''],
    [' /v1/me ', '/v1/me'],
    [origin, '/'],
    ['https://API.example.com:443/v1/me', '/v1/me'],
  ])('converts %s to a public path', (input, path) => {
    expect(httpTestPath(input, origin)).toBe(path)
  })

  it.each([
    'http://api.example.com/me', 'https://other.example/me', `${origin}:8443/me`,
    'https://user:pass@api.example.com/me', '//other.example', `${origin}//other.example`,
    '/me?token=secret', `${origin}/me#fragment`, '/a\\b', '/a\nb', 'me',
  ])('rejects %s', (input) => {
    expect(() => httpTestPath(input, origin)).toThrow()
  })
})
