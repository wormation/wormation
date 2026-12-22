// The supported subset is defined by InputSchema in crates/triggers/src/subflow.rs.
export const MAX_INPUT_FIELDS = 100
export const MAX_TEXT_LENGTH = 2 ** 32 - 1

export const inputFieldTypes = {
  string: 'Text',
  number: 'Number',
  integer: 'Whole number',
  boolean: 'True or false',
  object: 'Object',
  array: 'List',
}

export type InputFieldType = keyof typeof inputFieldTypes
export type InputField = {
  name: string
  type: InputFieldType
  required: boolean
  description: string
  maxLength?: number
  choices?: string
  itemType?: InputFieldType
  nested?: unknown
}

type ReadResult = { fields: InputField[] } | { error: string }

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

export function isInputFieldType(value: unknown): value is InputFieldType {
  return typeof value === 'string' && Object.hasOwn(inputFieldTypes, value)
}

export function isTextLength(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= MAX_TEXT_LENGTH
}

export function readInputSchema(value: unknown): ReadResult {
  if (value === undefined || (typeof value === 'string' && !value.trim())) return { fields: [] }
  if (typeof value === 'string') {
    try {
      value = JSON.parse(value)
    } catch {
      return { error: 'Enter valid JSON for the input schema.' }
    }
  }
  if (!isRecord(value) || (value.type !== undefined && value.type !== 'object')) {
    return { error: 'The schema must be a JSON object with type "object".' }
  }
  if (Object.keys(value).some((key) => !['type', 'properties', 'required'].includes(key))) {
    return { error: 'Use only "type", "properties", and "required" in the input schema.' }
  }
  const { properties = {}, required = [] } = value
  if (!isRecord(properties)) return { error: '"properties" must be an object with a definition for each field.' }
  if (!Array.isArray(required) || required.some((name: unknown) => typeof name !== 'string' || !Object.hasOwn(properties, name))) {
    return { error: '"required" must be a list of names already defined in "properties".' }
  }
  const entries = Object.entries(properties)
  if (entries.length > MAX_INPUT_FIELDS) return { error: `Define no more than ${MAX_INPUT_FIELDS} input fields.` }

  const fields: InputField[] = []
  for (const [name, property] of entries) {
    if (!name.trim()) return { error: 'Every input field needs a name.' }
    if (!isRecord(property) || !isInputFieldType(property.type)) {
      return { error: `Field "${name}" needs one of these types: string, number, integer, boolean, object, array.` }
    }
    if (Object.keys(property).some((key) => !['type', 'description', 'maxLength'].includes(key))) {
      return { error: `Field "${name}" supports only "type", "description", and "maxLength".` }
    }
    const { type, description = '', maxLength } = property
    if (typeof description !== 'string') return { error: `The description for "${name}" must be text.` }
    const limit = maxLength == null ? undefined : maxLength
    if (limit !== undefined && (type !== 'string' || !isTextLength(limit))) {
      return { error: `Use "maxLength" only for text fields, with a whole number from 0 to ${MAX_TEXT_LENGTH}.` }
    }
    fields.push({ name, type, description, required: required.includes(name), maxLength: limit })
  }
  return { fields }
}

export function writeInputSchema(fields: readonly InputField[]) {
  return {
    type: 'object',
    properties: Object.fromEntries(fields.map(({ name, type, description, maxLength }) => [
      name, { type, description: description || undefined, maxLength },
    ])),
    required: fields.filter((field) => field.required).map((field) => field.name),
  }
}
