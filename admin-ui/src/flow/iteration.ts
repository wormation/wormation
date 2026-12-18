import type { InjectionKey } from 'vue'
import type { NodeData } from './convert'
import { type Config, type Field, isDatabaseNode } from './schema'

export function controlled(data: NodeData) {
  return data.type === 'core.loop' && data.behaviorVersion === 2
    && (data.config.mode === 'condition' || data.config.mode === 'pagination')
}

export const loopContext: InjectionKey<{
  source: (loop: string) => ReturnType<typeof preset> | undefined
  binding: (id: string) => string | undefined
}> = Symbol('loop control')

function variables(value: unknown, prefix: string): string[] {
  if (!value || typeof value !== 'object') return [prefix]
  if (Array.isArray(value)) return []
  return Object.entries(value).flatMap(([name, v]) =>
    /^[_a-zA-Z]\w*$/.test(name) ? variables(v, `${prefix}.${name}`) : [])
}

export function preset(id: string, data: NodeData, outputs: string[]) {
  const { config, type } = data
  if (data.disabled || (data.pinData && data.pinData !== '{}')) return
  const table = type === 'core.internal_table' && (config.operation ?? 'list') === 'list'
  const sql = isDatabaseNode(type) && config.operation === 'select'
  const port = table || sql ? 'page' : 'main'
  if (!outputs.includes(port)) return
  let targets: string[] = []
  if (table || sql) targets = [table ? 'cursor' : 'offset']
  else if (type === 'core.http' && !config.paginate && Array.isArray(config.query)) {
    targets = config.query.flatMap(pair => pair && typeof pair.name === 'string' && pair.name ? [`query.${pair.name}`] : [])
  } else if (type === 'integration.graphql' && typeof config.body === 'string') {
    try {
      const body: unknown = JSON.parse(config.body)
      if (body && typeof body === 'object' && 'variables' in body && body.variables) targets = variables(body.variables, 'variables')
    } catch { return }
  }
  if (!targets.length) return
  return {
    source: id, port, targets, target: targets[0],
    condition: port === 'page' ? '{{ $json.hasMore }}' : '{{ $json.body.hasMore }}',
    nextValue: sql ? '{{ $json.nextOffset }}' : table ? '{{ $json.nextCursor }}' : '{{ $json.body.nextCursor }}',
  }
}

export function changeMode(config: Config, mode: unknown, source?: ReturnType<typeof preset>): Config {
  const next = { ...config }
  for (const key of ['source', 'port', 'target', 'condition', 'nextValue', 'nextInput', 'check']) delete next[key]
  if (mode === 'forEach') return { ...next, mode, output: 'items' }
  const common = { ...next, mode, output: 'summary', execution: 'sequential', batchFailure: 'stop', maxIterations: config.maxIterations ?? 1000 }
  if (mode === 'condition') return { ...common, check: 'until', condition: "{{ $json.status == 'done' }}" }
  if (!source) return common
  const { source: id, port, target, condition, nextValue } = source
  return { ...common, source: id, port, target, condition, nextValue }
}

export function loopFields(fields: Field[], config: Config, source?: ReturnType<typeof preset>): Field[] {
  const page = config.mode === 'pagination'
  const active = page || config.mode === 'condition'
  const names = active
    ? ['mode', ...(page ? ['source', 'port', 'condition', 'nextValue', 'target'] : ['check', 'condition', 'nextInput']), 'maxIterations', 'pauseMs', 'output']
    : ['mode', 'batchSize', 'execution', 'concurrency', 'pauseMs', 'batchFailure', 'output']
  return names.flatMap((name): Field[] => {
    const field = fields.find(f => f.name === name)
    if (!field) return []
    if (name === 'output') return [{ ...field, options: field.options?.filter(o => o.value !== (active ? 'items' : 'last')) }]
    if (name === 'pauseMs' && active) return [{ ...field, label: 'Delay between iterations (ms)' }]
    if (['source', 'port', 'target'].includes(name)) {
      const values = !source ? [] : name === 'source' ? [source.source] : name === 'port' ? [source.port] : source.targets
      return [{ ...field, type: 'select', options: values.map(value => ({ value, label: value })) }]
    }
    return [field]
  })
}
