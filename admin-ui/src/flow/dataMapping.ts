import type { InjectionKey, Ref } from 'vue'

export const DATA_FIELD = 'application/x-wormation-field'
export const DATA_FIELD_LABEL = 'application/x-wormation-field-label'
export const DATA_ARRAY_PATH = 'application/x-wormation-array-path'
export const DATA_OBJECT_PATH = 'application/x-wormation-object-path'

/** Dotted path of an array or object, if it can be written as one. */
export type MappedPath = { arrayPath?: string; objectPath?: string }
export type DataField = MappedPath & { path: string; label: string; depth: number; type: string; preview?: string; description?: string; stringPath?: string }
export type InsertMapping = (expression: string, path?: MappedPath) => boolean
export type InputPage = {
  runId?: string
  nodeId: string
  sourceNodeId: string
  sourcePort: string
  offset: number
  label: string
  items: unknown[]
}

export const expressionInputPage: InjectionKey<Readonly<Ref<InputPage | undefined>>> = Symbol('expression input page')
export const expressionNodes: InjectionKey<Readonly<Ref<{ value: string; label: string }[]>>> = Symbol('expression nodes')
export const expressionRunFields: InjectionKey<Readonly<Ref<readonly DataField[]>>> = Symbol('expression run fields')
export const mappingTarget: InjectionKey<(insert: InsertMapping) => void> = Symbol('mapping target')

const MAX_PREVIEW_LENGTH = 80

function previewValue(value: unknown): string {
  if (typeof value === 'string') {
    let preview = '"'
    let consumed = 0
    // Escape complete characters and leave room for the closing quote and any ellipsis.
    for (const character of value) {
      consumed += character.length
      const escaped = JSON.stringify(character).slice(1, -1)
      const suffixLength = consumed < value.length ? 2 : 1
      if (preview.length + escaped.length + suffixLength > MAX_PREVIEW_LENGTH) return `${preview}…"`
      preview += escaped
    }
    return `${preview}"`
  }
  if (Array.isArray(value)) return `Array (${value.length} ${value.length === 1 ? 'item' : 'items'})`
  if (value !== null && typeof value === 'object') {
    const count = Object.keys(value).length
    return `Object (${count} ${count === 1 ? 'key' : 'keys'})`
  }
  return String(value)
}

export function fieldSegment(name: string): string {
  return /^[A-Za-z_]\w*$/.test(name) ? `.${name}` : `[${JSON.stringify(name)}]`
}

export function dataFields(items: unknown[], includePreviews = false, root = '$json'): DataField[] {
  const fields = new Map<string, DataField>()
  function visit(value: unknown, path: string, depth: number, dotPath: string | undefined) {
    if (depth > 6 || value === null || typeof value !== 'object') return
    const children = Array.isArray(value) ? Object.entries(value.slice(0, 3)) : Object.entries(value)
    for (const [name, child] of children) {
      if (fields.size >= 120) break
      const segment = Array.isArray(value) ? `[${name}]` : fieldSegment(name)
      const next = path + segment
      const nextDotPath = dotPath === undefined || !name || name.includes('.') ? undefined
        : dotPath ? `${dotPath}.${name}` : name
      const type = child === null ? 'null' : Array.isArray(child) ? 'array' : typeof child
      if (!fields.has(next)) {
        const field: DataField = { path: next, label: name, depth, type }
        if (includePreviews) field.preview = previewValue(child)
        if (nextDotPath && nextDotPath.trim() === nextDotPath) {
          if (type === 'array') field.arrayPath = nextDotPath
          else if (type === 'object') field.objectPath = nextDotPath
          else if (type === 'string') field.stringPath = nextDotPath
        }
        fields.set(next, field)
      }
      visit(child, next, depth + 1, nextDotPath)
    }
  }
  for (const item of items) visit(item, root, 0, root === '$json' ? '' : undefined)
  return [...fields.values()]
}

export function dragDataField(event: { dataTransfer: Pick<DataTransfer, 'effectAllowed' | 'setData'> | null }, field: DataField) {
  if (!event.dataTransfer) return
  const expression = `{{ ${field.path} }}`
  event.dataTransfer.effectAllowed = 'copy'
  event.dataTransfer.setData(DATA_FIELD, expression)
  event.dataTransfer.setData(DATA_FIELD_LABEL, field.label)
  if (field.arrayPath) event.dataTransfer.setData(DATA_ARRAY_PATH, field.arrayPath)
  if (field.objectPath) event.dataTransfer.setData(DATA_OBJECT_PATH, field.objectPath)
  event.dataTransfer.setData('text/plain', expression)
}

export function allowMapping(event: DragEvent, enabled: boolean) {
  if (enabled && event.dataTransfer?.types.includes(DATA_FIELD)) {
    event.preventDefault()
    event.dataTransfer.dropEffect = 'copy'
  }
}

export function insertTemplate(expression: string, current: unknown, input?: EventTarget | null): string {
  if (typeof current !== 'string' || !current) return expression
  if (input instanceof HTMLTextAreaElement || input instanceof HTMLInputElement) {
    const start = input.selectionStart ?? current.length
    const end = input.selectionEnd ?? start
    return current.slice(0, start) + expression + current.slice(end)
  }
  return current + expression
}
