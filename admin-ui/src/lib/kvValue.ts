import { encodeTypedValue } from './typedValue'

export const kvTypes = new Map([
  ['text', 'Text'], ['number', 'Number'], ['boolean', 'Boolean'],
  ['date', 'Date'], ['datetime', 'Date and time'], ['object', 'Object'],
  ['array', 'Array'], ['null', 'Null'],
])

export function kvType(kind: string) {
  return kind === 'string' ? 'text' : kind
}

export function kvText(value: unknown): string {
  return typeof value === 'string' ? value : value === undefined ? '' : JSON.stringify(value)
}

export function encodeKvValue(type: string, text: string): string | undefined {
  if (type === 'date' || type === 'datetime') {
    const day = text.slice(0, 10)
    if (!/^\d{4}-\d\d-\d\d$/.test(day) || day.startsWith('0000')) return
    const date = new Date(`${day}T00:00:00Z`)
    if (Number.isNaN(date.getTime()) || date.toISOString().slice(0, 10) !== day) return
    if (type === 'date' ? text !== day
      : !/^T(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d{1,6})?$/.test(text.slice(10))) return
    return JSON.stringify(text)
  }
  return encodeTypedValue(kvTypes.get(type) ?? '', text)
}

export function kvHint(type: string) {
  if (type === 'date') return 'Enter a calendar date, for example 2028-02-29.'
  if (type === 'datetime') return 'Enter local date and time without an offset, for example 2028-02-29T09:30:00.'
  return `Enter a valid ${kvTypes.get(type)?.toLowerCase() ?? 'JSON'} value.`
}

export function kvPreviewIssue(type: string, value: unknown): string {
  if (type === 'auto') return ''
  const actual = value === null ? 'null' : Array.isArray(value) ? 'array' : kvType(typeof value)
  if (actual === 'text' && (type === 'date' || type === 'datetime')) {
    return encodeKvValue(type, kvText(value)) === undefined ? kvHint(type) : ''
  }
  return type === actual ? '' : `Expected ${kvTypes.get(type)}, received ${kvTypes.get(actual) ?? actual}.`
}
