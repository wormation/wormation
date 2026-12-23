import { record } from './agentLibrary'

export type McpTool = { name: string; description: string; schema: Record<string, unknown>; readOnlyHint?: boolean }

export function pinnedTool(value: unknown): McpTool | undefined {
  if (!record(value) || typeof value.name !== 'string' || !value.name || !record(value.schema)) return undefined
  return {
    name: value.name, schema: value.schema,
    description: typeof value.description === 'string' ? value.description : '',
    ...(value.readOnlyHint === true && { readOnlyHint: true }),
  }
}

/** Compares the contract that the server page checks. The hint is not part of it. */
export function sameContract(a: McpTool, b: McpTool) {
  const contract = (tool: McpTool) => JSON.stringify([tool.name, tool.description, sorted(tool.schema)])
  return contract(a) === contract(b)
}

function sorted(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(sorted)
  if (!record(value)) return value
  return Object.fromEntries(Object.keys(value).sort().map(key => [key, sorted(value[key])]))
}

/**
 * The entered arguments plus a placeholder for each missing required property.
 * Undefined when nothing is missing, or when the text is not a JSON object the
 * author can keep.
 */
export function withRequired(source: unknown, schema: Record<string, unknown>): string | undefined {
  let args = source ?? {}
  if (typeof args === 'string') {
    try { args = JSON.parse(args.trim() || '{}') } catch { return undefined }
  }
  if (!record(args)) return undefined
  const current = args
  const required = Array.isArray(schema.required) ? schema.required.filter(name => typeof name === 'string') : []
  const missing = required.filter(name => !Object.hasOwn(current, name))
  if (!missing.length) return undefined
  const added = missing.map(name => [name, `{{ $json${/^[A-Za-z_]\w*$/.test(name) ? `.${name}` : `[${JSON.stringify(name)}]`} }}`])
  return JSON.stringify({ ...current, ...Object.fromEntries(added) }, null, 2)
}
