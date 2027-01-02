type Target = { id: string; field: string }
export type ScreenRule = Target & (
  | { action: 'block' | 'redact'; pattern: string }
  | { action: 'maxLength'; maxChars: number | null }
)

export const MAX_RULES = 16
const encoder = new TextEncoder()
const bytes = (text: string) => encoder.encode(text).length

// Keep fields the form cannot round-trip in the original JSON editor.
function editable(value: unknown): value is ScreenRule {
  if (!value || typeof value !== 'object' || Object.keys(value).length !== 4
    || !('id' in value) || typeof value.id !== 'string'
    || !('field' in value) || typeof value.field !== 'string'
    || !('action' in value) || /[\r\n]/.test(value.id + value.field)) return false
  if (value.action === 'maxLength') {
    return 'maxChars' in value && (value.maxChars === null
      || (typeof value.maxChars === 'number' && Number.isFinite(value.maxChars)
        && Math.abs(value.maxChars) <= Number.MAX_SAFE_INTEGER))
  }
  return (value.action === 'block' || value.action === 'redact')
    && 'pattern' in value && typeof value.pattern === 'string' && !value.pattern.includes('\r')
}

export function readRules(value: unknown): { rules: ScreenRule[]; error?: string } {
  if (value === undefined) return { rules: [] }
  let list: unknown = value
  if (typeof value === 'string') {
    if (bytes(value) > 32768) return { rules: [], error: 'Screening rules exceed 32 KiB. Shorten the JSON to return to the form.' }
    try { list = JSON.parse(value) } catch { return { rules: [], error: 'Enter valid JSON to return to the form.' } }
  }
  // Avoid mounting an unbounded number of editors for pasted/imported lists.
  if (Array.isArray(list) && list.length > MAX_RULES) {
    return { rules: [], error: 'Remove extra rules in JSON. The maximum is 16.' }
  }
  if (!Array.isArray(list) || !list.every(editable)) {
    return { rules: [], error: 'The form needs an array of rules with id, field, action and pattern or maxChars. Edit this value in JSON to keep all fields.' }
  }
  // JSON.parse collapses repeated keys. Each editable row has four scalar
  // properties, so any additional key would be lost on the first form edit.
  if (typeof value === 'string' && (value.match(/"(?:[^"\\]|\\.)*"\s*:/g)?.length ?? 0) !== list.length * 4) {
    return { rules: [], error: 'Remove duplicate keys in JSON to return to the form.' }
  }
  return { rules: list }
}

// Escape only syntax active outside a character class in a Rust regex.
export function literalPattern(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

export function literalText(pattern: string): string | undefined {
  const text = pattern.replace(/\\([.*+?^${}()|[\]\\])/g, '$1')
  return literalPattern(text) === pattern ? text : undefined
}

export function pathError(path: string): string | undefined {
  if (bytes(path) > 128 || path.split('.').some(key => !key || key.trim() !== key)
      || /[\r\n]/.test(path) || path.includes('{{')) {
    return 'Use a dot path up to 128 bytes, such as text or messages.0.content.'
  }
}

export function listError(value: unknown, count: number): string | undefined {
  if (bytes(typeof value === 'string' ? value : JSON.stringify(value ?? [])) > 32768) return 'Screening rules exceed 32 KiB.'
  if (!count) return 'Add at least one rule.'
  if (count > MAX_RULES) return 'Remove extra rules. The maximum is 16.'
}

export function ruleErrors(row: ScreenRule, rules: ScreenRule[], index: number, failure = '') {
  const id = !/^[a-zA-Z0-9_-]{1,40}$/.test(row.id)
    ? 'Use 1–40 letters (A–Z, a–z), digits, underscores or hyphens.'
    : rules.some((other, i) => i !== index && other.id === row.id) ? 'Choose a unique rule ID.' : undefined
  const match = row.action === 'maxLength'
    ? (!row.maxChars || !Number.isInteger(row.maxChars) || row.maxChars < 1 || row.maxChars > 16384)
      ? 'Enter a whole number from 1 to 16,384.' : undefined
    : !row.pattern ? 'Enter text or a pattern to match.'
      : bytes(row.pattern) > 512 ? 'The pattern exceeds 512 bytes after escaping.' : undefined
  const server = failure.match(/\brule ([\w-]+): (.+)/)
  const target = server?.[2]?.startsWith('expected an ID') || server?.[2]?.startsWith('use a 1–40')
    ? String(index + 1) : row.id
  return { id, field: pathError(row.field), match, server: server?.[1] === target ? server[2] : undefined }
}
