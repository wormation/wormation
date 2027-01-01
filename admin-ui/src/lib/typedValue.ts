/** Encode explicit user input without guessing whether text is JSON. */
export function encodeTypedValue(type: string, text: string): string | undefined {
  if (type === 'Text') return JSON.stringify(text)
  if (type === 'Null') return 'null'
  try {
    const raw: unknown = JSON.parse(text)
    if (type === 'Number' && typeof raw === 'number' && Number.isFinite(raw)
      || type === 'Boolean' && typeof raw === 'boolean'
      || type === 'Array' && Array.isArray(raw)
      || type === 'Object' && raw !== null && typeof raw === 'object' && !Array.isArray(raw)) return JSON.stringify(raw)
  } catch { /* incomplete draft */ }
  return undefined
}
