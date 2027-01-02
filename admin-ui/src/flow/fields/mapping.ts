import type { InjectionKey, Ref } from 'vue'
import { credentialClient, tableClient } from '@/api/client'
import { InternalColumnKind, type InternalColumn } from '@/gen/wormation/v1/table_pb'
import { isDatabaseNode, type Config } from '../schema'
import { fieldSegment } from '../dataMapping'
import { resultFields } from './resultSchema'
import { questions } from './decisions'
import type { Flow } from '@/gen/wormation/v1/flow_pb'

export type Field = { path: string[]; type: string; displayName?: string; conversion?: string; required?: boolean; generated?: boolean; hasDefault?: boolean; nullable?: boolean }
export type Table = { id: string; name: string; config: Config; direction: 'source' | 'target'; internal?: boolean }
export const mappingContext: InjectionKey<Readonly<Ref<{
  resultFields?: Field[]
  newNode?: boolean
  clearCache?: (nodeId: string) => Promise<void>
  previewDraft?: () => Flow
  flowId: string; flowName?: string; tables: Table[]; unconfiguredOutputs: string[]; unconfiguredInternal: string[]; mappedKeys: Set<string>
}>>> = Symbol('mapping')

export function mappingNeighbors(
  selected: string | undefined | null,
  nodes: readonly { id: string; data: { name?: string; type: string; config: Config } }[],
  edges: readonly { source: string; target: string; sourceHandle?: string | null }[],
) {
  const tables: Table[] = []
  const unconfiguredOutputs: string[] = []
  const unconfiguredInternal: string[] = []
  const mappedKeys = new Set<string>()
  const declared = new Map<string, Field>()
  const inputs = edges.filter(e => e.target === selected)
  const upstream = new Set(inputs.filter(e => !e.sourceHandle || e.sourceHandle === 'main').map(e => e.source))
  const downstream = new Set(edges.filter(e => e.source === selected && (!e.sourceHandle || e.sourceHandle === 'main')).map(e => e.target))
  for (const { id, data } of nodes) {
    const { type, config } = data
    if ((type === 'ai.decide' || type === 'ai.yesNo') && inputs.some(e => e.source === id && e.sourceHandle !== 'error')) {
      const root = String(config.outputField ?? 'decision')
      const rows = type === 'ai.yesNo' ? [{ name: '', type: 'predicate' }] : questions(config) ?? []
      for (const q of rows) {
        const path = q.name ? [root, q.name] : [root]
        const add = (name: string, type: string) => {
          const field = { path: [...path, name], type }
          declared.set(key(field.path), field)
        }
        add('type', 'string')
        add('answer', q.type === 'predicate' ? 'boolean' : q.type === 'choice' ? 'string' : 'number')
        if (q.type === 'predicate') add('probability', 'number')
        else {
          add('confidence', 'number')
          add('probabilities', 'object')
          if (q.type === 'score') add('level', 'string')
        }
      }
    }
    if (upstream.has(id)) {
      for (const field of resultFields(type, config.outputSchema)) declared.set(key(field.path), field)
    }
    if (type === 'core.mapFields' && inputs.length === 1 && upstream.has(id) && Array.isArray(config.rules)) {
      for (const rule of config.rules) {
        if (isRule(rule) && rule.to.length === 1 && rule.to[0]) mappedKeys.add(rule.to[0])
      }
    }
    const internal = type === 'core.internal_table'
    if (!internal && !isDatabaseNode(type)) continue
    const name = data.name || id
    const operation = config.operation ?? (internal ? 'list' : 'select')
    const readable = internal ? ['list', 'get', 'create', 'upsert', 'update'] : ['select']
    const writable = internal ? ['create', 'upsert', 'update'] : ['insert', 'upsert']
    if (upstream.has(id) && typeof operation === 'string' && readable.includes(operation)) {
      tables.push({ id, name, config, internal, direction: 'source' })
    }
    if (!downstream.has(id)) continue
    if (typeof operation === 'string' && writable.includes(operation)) {
      tables.push({ id, name, config, internal, direction: 'target' })
    } else if (internal) unconfiguredInternal.push(name)
    else unconfiguredOutputs.push(name)
  }
  return { tables, unconfiguredOutputs, unconfiguredInternal, mappedKeys, ...(declared.size ? { resultFields: [...declared.values()] } : {}) }
}

export function internalBindings(columns: readonly InternalColumn[], keys: ReadonlySet<string>, config: Config) {
  const values = record(config.values) ? config.values : {}
  const additions: Record<string, string> = {}
  const patch: Config = {}
  for (const column of columns) {
    if (!keys.has(column.key) || Object.hasOwn(values, column.id)) continue
    if (Array.isArray(config.clear) && config.clear.includes(column.id)) continue
    additions[column.id] = `{{ $json${fieldSegment(column.key)} }}`
  }
  if (Object.keys(additions).length) patch.values = { ...values, ...additions }
  if (config.operation === 'update') {
    if (keys.has('id') && !config.rowId) patch.rowId = '{{ $json.id }}'
    if (keys.has('revision') && config.revision == null) patch.revision = '{{ $json.revision }}'
  }
  return patch
}
export type Rule = { to: string[]; from?: string[]; expr?: string; literal?: unknown; transforms?: string[]; type?: string; missing?: string; null?: string; fallback?: unknown }
export type Candidate = { rule: Rule; reason: string; selected: boolean }
export const casts = ['copy', 'string', 'integer', 'decimal-string', 'boolean']
export function targetRuleDefaults(field: Field): Rule {
  return field.conversion ? { to: field.path, type: field.conversion } : { to: field.path }
}
export const key = (path: string[]) => JSON.stringify(path)
export const label = (path: string[]) => path.map(fieldSegment).join('').replace(/^\./, '')
export const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v)
const path = (v: unknown): v is string[] => Array.isArray(v) && !!v.length && v.every(p => typeof p === 'string' && !!p)
export function isField(v: unknown): v is Field {
  return record(v) && path(v.path) && typeof v.type === 'string'
    && (v.displayName === undefined || typeof v.displayName === 'string')
    && (v.conversion === undefined || (typeof v.conversion === 'string' && casts.includes(v.conversion)))
    && ['generated', 'required', 'hasDefault', 'nullable'].every(k => v[k] === undefined || typeof v[k] === 'boolean')
}
export function isRule(v: unknown): v is Rule {
  return record(v) && path(v.to) && (v.from === undefined || path(v.from))
    && (v.transforms === undefined || (Array.isArray(v.transforms) && v.transforms.length <= 8 && v.transforms.every(step => typeof step === 'string')))
    && ['type', 'missing', 'null', 'expr'].every(k => v[k] === undefined || typeof v[k] === 'string')
}

export function discover(rows: unknown[]): Field[] {
  const found = new Map<string, Field>()
  function visit(value: unknown, parent: string[]) {
    if (!record(value) || parent.length >= 32) return
    for (const [name, child] of Object.entries(value)) {
      if (found.size >= 512) break
      if (!name) continue
      const path = [...parent, name]
      const type = child === null ? 'unknown' : Array.isArray(child) ? 'array' : typeof child
      const previous = found.get(key(path))
      if (!previous) found.set(key(path), { path, type })
      else if (previous.type !== type) previous.type = 'unknown'
      visit(child, path)
    }
  }
  for (const row of rows.slice(0, 10)) visit(row, [])
  return [...found.values()]
}

function family(type: string) {
  const name = type.toLowerCase().split('(')[0] ?? ''
  if (name === 'multi_select' || name === 'tags') return 'array'
  if (['varchar','text','char','character varying','character','string','longtext'].includes(name)) return 'string'
  if (['int','integer','int4'].includes(name)) return 'integer'
  if (['bool','boolean'].includes(name)) return 'boolean'
  return name
}
const normalized = (name: string) => name.toLowerCase().replace(/[_ -]/g, '')
const matchName = (field: Field) => normalized(field.displayName || field.path.at(-1) || '')
export function matchFields(sources: Field[], targets: Field[], rules: Rule[]) {
  const candidates: Candidate[] = []
  const issues = new Map<string, string>()
  const used = new Set(rules.map(r => key(r.to)))
  for (const target of targets) {
    const id = key(target.path)
    if (target.generated || used.has(id) || target.type === 'object') continue
    const exact = sources.filter(f => key(f.path) === id)
    const near = sources.filter(f => matchName(f) === matchName(target))
    const sameParent = near.filter(f => key(f.path.slice(0,-1).map(normalized)) === key(target.path.slice(0,-1).map(normalized)))
    const matches = exact.length ? exact : sameParent.length ? sameParent : near
    if (matches.length > 1) { issues.set(id, 'Ambiguous'); continue }
    const source = matches[0]
    if (!source) continue
    const compatible = target.conversion === 'copy' || (family(source.type) === family(target.type) && target.type !== 'unknown')
    if (!compatible) issues.set(id, 'Check types')
    candidates.push({ rule: { from: source.path, ...targetRuleDefaults(target) }, selected: compatible,
      reason: `${exact.length ? 'Exact path' : 'Normalized name'} · ${source.type} → ${target.type}` })
  }
  return { candidates, issues }
}

export function aiCandidates(input: unknown, sources: Field[], targets: Field[]): Candidate[] {
  if (!Array.isArray(input)) throw new Error('Invalid suggestions')
  const seen = new Set<number>()
  return input.map((item: unknown) => {
    if (!record(item) || typeof item.source !== 'number' || typeof item.target !== 'number'
      || typeof item.reason !== 'string' || typeof item.transform !== 'string' || !casts.includes(item.transform)
      || seen.has(item.target)) {
      throw new Error('Invalid field suggestion')
    }
    const source = sources[item.source]
    const target = targets[item.target]
    if (!source || !target || target.generated) throw new Error('Invalid field suggestion')
    seen.add(item.target)
    return { selected: false, reason: item.reason, rule: { from: source.path, to: target.path, type: target.conversion ?? item.transform } }
  })
}

export async function tableFields(table: Table, signal: AbortSignal): Promise<Field[]> {
  if (table.internal) {
    const { tableId, operation } = table.config
    if (typeof tableId !== 'string' || !tableId) throw new Error(`Choose a table in ${table.name} first.`)
    const { schema } = await tableClient.getTable({ tableId }, { signal })
    if (!schema) throw new Error(`The table in ${table.name} is unavailable.`)
    const fields: Field[] = []
    if (table.direction === 'source' || operation === 'update') {
      fields.push({ path: ['id'], type: 'uuid' }, { path: ['revision'], type: 'integer' })
    }
    for (const column of schema.columns) {
      const type = column.spec && InternalColumnKind[column.spec.kind]?.toLowerCase()
      if (!column.key || !type) throw new Error('Unsupported internal table column. Refresh the table schema.')
      fields.push({ path: [column.key], displayName: column.spec?.name, type, nullable: true })
    }
    if (!fields.length) throw new Error('Add columns to the internal table first.')
    return fields
  }
  const { credential, namespace, relation } = table.config
  if (typeof credential !== 'string' || typeof namespace !== 'string' || typeof relation !== 'string') {
    throw new Error('Choose a credential, namespace and table in the database node first.')
  }
  const fields: Field[] = []
  let offset = 0
  const options = { signal, timeoutMs: 12000 }
  while (!signal.aborted) {
    const { jobId } = await credentialClient.beginDatabaseCatalog({ credentialId: credential, namespace, relation, limit: 50, offset }, options)
    const deadline = Date.now() + 15000
    while (true) {
      const job = await credentialClient.getDatabaseCatalog({ jobId }, options)
      if (job.status === 'failed') throw new Error(job.error || 'Could not load columns')
      if (job.status === 'succeeded') {
        for (const name of job.names) {
          const meta = job.columns.find(c => c.name === name)
          fields.push(meta ? { path: [name], type: meta.nativeType, generated: meta.generated, nullable: meta.nullable,
            required: !meta.nullable && !meta.hasDefault && !meta.generated, hasDefault: meta.hasDefault } : { path: [name], type: 'unknown' })
        }
        if (fields.length > 512) throw new Error('More than 512 columns. Define the desired fields manually.')
        if (job.nextOffset === undefined) return fields
        offset = job.nextOffset
        break
      }
      if (signal.aborted || Date.now() >= deadline) throw new Error('Catalog request cancelled or timed out')
      await new Promise(resolve => setTimeout(resolve, 350))
    }
  }
  return []
}
