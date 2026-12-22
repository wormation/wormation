import { isInputFieldType, MAX_INPUT_FIELDS, type InputField } from './subflowInputSchema'

function object(v: unknown): v is Record<string, unknown> {
  return !!v && typeof v === 'object' && !Array.isArray(v)
}

function supported(v: unknown, depth: number): v is Record<string, unknown> {
  if (depth > 10 || !object(v) || !isInputFieldType(v.type)) return false
  if (v.description !== undefined && typeof v.description !== 'string') return false
  const keys = ['type', 'description']
  if (v.type === 'object') {
    keys.push('properties', 'required', 'additionalProperties')
    if (v.additionalProperties !== undefined && typeof v.additionalProperties !== 'boolean') return false
    const properties = v.properties ?? {}
    if (!object(properties) || v.properties === null || Object.keys(properties).length > MAX_INPUT_FIELDS) return false
    if (!Object.entries(properties).every(([key, child]) => key.trim() && supported(child, depth + 1))) return false
    if (v.required !== undefined && (!Array.isArray(v.required) || !v.required.every(k => typeof k === 'string' && Object.hasOwn(properties, k)))) return false
  } else if (v.type === 'array') {
    keys.push('items')
    if (v.items !== undefined && (!supported(v.items, depth + 1) || v.items.type === 'array' || v.items.enum || v.items.description)) return false
  } else if (v.type === 'string') {
    keys.push('enum')
    if (v.enum !== undefined && (!Array.isArray(v.enum) || !v.enum.length || !v.enum.every(x => typeof x === 'string' && x.length && !/[\n\r]/.test(x)))) return false
  }
  return Object.keys(v).every(key => keys.includes(key))
}

export function decodeSchema(value: unknown): unknown {
  if (typeof value !== 'string') return value
  try { return JSON.parse(value) } catch { return undefined }
}

export function readResultSchema(value: unknown): { fields: InputField[] } | { error: string } {
  const root = decodeSchema(value)
  if (!supported(root, 0) || root.type !== 'object') return { error: 'This schema needs the JSON editor. Its original content is preserved.' }
  const fields: InputField[] = []
  for (const [name, property] of Object.entries(object(root.properties) ? root.properties : {})) {
    if (!object(property) || !isInputFieldType(property.type)) continue
    const items = object(property.items) ? property.items : undefined
    fields.push({
      name, type: property.type, description: typeof property.description === 'string' ? property.description : '',
      required: Array.isArray(root.required) && root.required.includes(name),
      choices: Array.isArray(property.enum) ? property.enum.join('\n') : '',
      itemType: isInputFieldType(items?.type) ? items.type : undefined,
      nested: property.type === 'object' ? property : items,
    })
  }
  return { fields }
}

export function writeResultSchema(original: unknown, fields: InputField[]) {
  const root = decodeSchema(original)
  const properties = Object.fromEntries(fields.map(f => {
    const nested = object(f.nested) && f.nested.type === 'object' ? f.nested : { type: 'object' }
    const property: Record<string, unknown> = f.type === 'object' ? { ...nested } : { type: f.type }
    if (f.description) property.description = f.description
    else delete property.description
    if (f.type === 'string' && f.choices) property.enum = [...new Set(f.choices.split('\n').filter(Boolean))]
    if (f.type === 'array' && f.itemType) property.items = f.itemType === 'object' ? nested : { type: f.itemType }
    return [f.name, property]
  }))
  const schema = { ...(object(root) ? root : {}), type: 'object', properties, required: fields.filter(f => f.required).map(f => f.name) }
  return typeof original === 'string' ? JSON.stringify(schema, null, 2) : schema
}

export function inferResultSchema(example: string) {
  const root: unknown = JSON.parse(example)
  if (!object(root)) throw new Error('Paste a JSON object.')
  function infer(value: unknown, depth: number): Record<string, unknown> {
    if (depth > 10) throw new Error('Use an example with at most ten levels.')
    if (Array.isArray(value)) return value.length ? { type: 'array', items: infer(value[0], depth+1) } : { type: 'array' }
    if (object(value)) {
      if (Object.keys(value).length > MAX_INPUT_FIELDS) throw new Error('Use up to 100 fields per object.')
      return { type: 'object', properties: Object.fromEntries(Object.entries(value).map(([k,v]) => [k, infer(v,depth+1)])), required: Object.keys(value) }
    }
    if (value === null) throw new Error('Replace null with an example value.')
    return { type: Number.isInteger(value) ? 'integer' : typeof value }
  }
  return infer(root, 0)
}

export function resultFields(kind: string, value: unknown) {
  const fields: { path: string[]; type: string }[] = []
  function visit(v: unknown, path: string[]) {
    if (!object(v) || path.length > 7 || fields.length >= 120) return
    if (path.length) fields.push({ path, type: typeof v.type === 'string' ? v.type : 'unknown' })
    if (object(v.properties)) for (const [key,child] of Object.entries(v.properties)) visit(child,[...path,key])
  }
  if (kind === 'ai.agent' || kind === 'ai.extract') visit(decodeSchema(value), kind === 'ai.agent' ? ['result'] : [])
  return fields
}
