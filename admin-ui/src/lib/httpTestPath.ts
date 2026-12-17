/** Only the path goes into public credential metadata. The worker owns the destination. */
export function httpTestPath(input: string, origin: string | undefined): string {
  const value = input.trim()
  if (!value) return ''
  if (/[\\?#\p{Cc}]/u.test(value) || value.startsWith('//')) {
    throw new Error('Use a path starting with one slash, without a query string, fragment or backslash.')
  }
  if (value.startsWith('/')) return value

  const endpoint = URL.parse(value)
  const allowed = origin && URL.parse(origin)
  if (!allowed) throw new Error('Enter the allowed origin first.')
  if (!endpoint || !/^https?:\/\//i.test(value) || endpoint.origin !== allowed.origin
    || endpoint.username || endpoint.password || endpoint.pathname.startsWith('//')) {
    throw new Error(`Use a test URL on ${allowed.origin} without embedded credentials, or enter a path such as /api/me.`)
  }
  return endpoint.pathname
}
