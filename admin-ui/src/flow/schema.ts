// Node metadata helpers: config form schema, ports and labels.
import { type NodeSettings, type NodeType, OnError } from '@/gen/wormation/v1/flow_pb'
import type { WorkflowOperator } from './fields/operators'
import { routedValues } from './fields/decisions'

export const MAIN = 'main'
export const ERROR = 'error'

/** dataTransfer type used when dragging a node type from the palette. */
export const DRAG_TYPE = 'application/x-wormation-node'

export type FieldType =
  | 'string'
  | 'text'
  | 'code'
  | 'number'
  | 'boolean'
  | 'select'
  | 'keyValue'
  | 'conditions'
  | 'assignments'
  | 'mergeFields'
  | 'mapping'
  | 'fakerFields'
  | 'rules'
  | 'credential'
  | 'subflow'
  | 'packageEntry'
  | 'subflowMapping'
  | 'aiModel'
  | 'questions'
  | 'hidden'
  | 'databaseTarget'
  | 'databaseSelect'
  | 'databaseWrite'
  | 'databaseArguments'

export type Choice = {
  value: string
  label: string
  disabled?: boolean
  parents?: string[]
  aliases?: string[]
  credential?: string
}

export type Field = {
  name: string
  label: string
  type: FieldType
  default?: unknown
  initial?: unknown
  namespaceLabel?: string
  required?: boolean
  description?: string
  placeholder?: string
  purpose?: 'decision'
  widget?: 'timezone' | 'checkbox' | 'columnFilters' | 'columnMapping' | 'agentTools' | 'agentSkills' | 'agentLimits' | 'agentLimit' | 'agentResult' | 'agentRepair' | 'mcpTool' | 'grpcDefinition' | 'grpcMethod' | 'extractResult' | 'decisionRoute' | 'decisionUncertain' | 'decisionMinimum' | 'decisionField'
    | 'screenTextRules'
  matchOperation?: string
  hideIf?: Record<string, string[]>
  optionGroup?: string
  runtimeExpression?: boolean
  httpCredentials?: string[]
  clearable?: boolean
  expression?: boolean
  templateKeyValues?: boolean
  /** Dropping an array writes its dotted path. */
  mapArrayPath?: boolean
  /** Dropping an object writes its dotted path while another field has one of these values. */
  mapObjectPath?: Record<string, string[]>
  runtimeType?: RuntimeParameterType
  options?: Choice[]
  searchable?: boolean
  lookup?: string
  lookupPublicHost?: string
  lookupParent?: string
  lookupParents?: { name: string; label: string; optional: boolean }[]
  lookupVariants?: { connection: string; when: Record<string, string[]>; parents: { name: string; label: string; optional: boolean }[] }[]
  dependsOn?: string
  confirmationFor?: string
  operators?: WorkflowOperator[]
  generators?: FakerGenerator[]
  maxFields?: number
  /** Show only while another field has one of these values. */
  showIf?: Record<string, string[]> | { field: string; values: string[] }
}

export type FakerParameter = { name: string; label: string } & (
  | { type: 'number'; default: number }
  | { type: 'string'; default: string }
  | { type: 'choices'; required: true }
)

export type FakerGenerator = {
  value: string
  label: string
  category: string
  parameters: FakerParameter[]
}

export type Config = Record<string, unknown>
export type RuntimeParameterType = 'string' | 'number' | 'boolean' | 'select' | 'array' | 'object' | 'json'

const PARAMETER_EXPRESSIONS = '$expressions'

export function parameterExpression(config: Config, name: string): string | undefined {
  const bindings = config[PARAMETER_EXPRESSIONS]
  if (typeof bindings !== 'object' || bindings === null || Array.isArray(bindings)) return undefined
  const expression: unknown = Object.getOwnPropertyDescriptor(bindings, name)?.value
  return typeof expression === 'string' ? expression : undefined
}

export function setParameterExpression(config: Config, name: string, expression?: string): Config {
  const previous = config[PARAMETER_EXPRESSIONS]
  const bindings: Config = typeof previous === 'object' && previous !== null && !Array.isArray(previous)
    ? { ...previous, [name]: expression }
    : { [name]: expression }
  if (expression === undefined) delete bindings[name]
  const updated = { ...config }
  if (Object.keys(bindings).length) updated[PARAMETER_EXPRESSIONS] = bindings
  else delete updated[PARAMETER_EXPRESSIONS]
  return updated
}

export function hiddenFromPicker(type: NodeType): boolean {
  if (!type.configSchemaJson) return false
  try {
    const schema: unknown = JSON.parse(type.configSchemaJson)
    return typeof schema === 'object' && schema !== null
      && 'hiddenFromPicker' in schema && schema.hiddenFromPicker === true
  } catch {
    return false
  }
}

export function fields(type: NodeType | undefined): Field[] {
  if (!type?.configSchemaJson) return []
  try {
    return (JSON.parse(type.configSchemaJson) as { fields?: Field[] }).fields ?? []
  } catch {
    return []
  }
}

export function isPlugin(type?: NodeType) {
  return type?.type.startsWith('tenantpkg.') || type?.type.startsWith('devlink.')
}

/** `version` is absent for development links. */
export type PluginRef = { source: 'tenantpkg' | 'devlink'; package: string; version?: string }

/** Reads the package from `tenantpkg.<package>.<kind>@<version>:<digest>` or `devlink.<package>.<kind>`. */
export function pluginRef(type: string): PluginRef | undefined {
  // Package IDs cannot contain dots; kinds can.
  const match = /^(tenantpkg|devlink)\.([^.@]+)(?:[^@]*@([^:]+))?/.exec(type)
  if (!match) return undefined
  return { source: match[1] as PluginRef['source'], package: match[2]!, version: match[3] }
}

/** The host lets plugins declare callback triggers only. */
export function isCallbackTrigger(type?: NodeType) {
  return !!type?.trigger && !!isPlugin(type)
}

/** Present the host-owned binding separately; leave the descriptor and draft untouched. */
export function editorFields(type?: NodeType): Field[] {
  const form = fields(type)
  if (!type || !isPlugin(type)) return form
  const inputs = form.filter(f => f.type !== 'credential')
  const binding = type.credentials.find(entry => entry.field === 'credential')
  if (!binding) return inputs
  const picker = form.find(f => f.name === binding.field && f.type === 'credential')
  return [{ name: binding.field, label: picker?.label || 'Connection', type: 'credential',
    required: binding.required, description: picker?.description }, ...inputs]
}

export function needsPluginApproval(type?: NodeType) {
  if (!type || !isPlugin(type)) return false
  try {
    const schema: unknown = JSON.parse(type.configSchemaJson)
    if (!schema || typeof schema !== 'object' || !('pluginCredential' in schema)) return false
    const binding = schema.pluginCredential
    return !!binding && typeof binding === 'object' && 'approved' in binding && binding.approved === false
  } catch {
    return false
  }
}

export function searchChoices<T extends Choice>(options: T[], query: string, matchValue = true) {
  const words = query.trim().toLowerCase().split(/\s+/)
  return options.filter(option => {
    const text = [option.label, matchValue ? option.value : '', ...(option.aliases ?? [])].join(' ').toLowerCase()
    return words.every(word => text.includes(word))
  })
}

export function filteredField(field: Field, config: Config, all: Field[]): Field {
  if (field.options?.some(o => o.credential)) {
    return { ...field, options: field.options.filter(o => o.credential === config.credential
      && (!field.confirmationFor || config[field.confirmationFor] === o.value)) }
  }
  if (!field.dependsOn) return field
  const parent = field.dependsOn in config ? config[field.dependsOn] : all.find(f => f.name === field.dependsOn)?.default
  const options = field.options?.filter(o => typeof parent === 'string' && o.parents?.includes(parent))
  return { ...field, options, required: true }
}

/** Call only for a deliberate user edit. A null selection suppresses defaults until repaired. */
export function changeChoice(all: Field[], config: Config, name: string, value: unknown) {
  let next = setParameterExpression({ ...config, [name]: value }, name)
  const changed = new Set([name])
  // Parents precede children in a validated descriptor.
  for (const field of all) {
    if (!field.dependsOn || !changed.has(field.dependsOn)) continue
    const selected = field.name in next ? next[field.name] : field.default
    const { options } = filteredField(field, next, all)
    if (!options?.some(o => !o.disabled && o.value === selected)) {
      next = setParameterExpression({ ...next, [field.name]: null }, field.name)
      changed.add(field.name)
    }
  }
  for (const field of all) {
    if (field.confirmationFor && changed.has(field.confirmationFor)) {
      next = setParameterExpression(next, field.name)
      delete next[field.name]
    }
  }
  return next
}

export function missingValue(field: Field, value: unknown, config: Config) {
  if (!field.required || parameterExpression(config, field.name) !== undefined) return false
  if (field.type === 'select' && field.options?.some(option => option.value === value)) return false
  const conditions = field.showIf
  if (conditions) {
    const keys = typeof conditions.field === 'string' ? [conditions.field] : Object.keys(conditions)
    if (keys.some(key => parameterExpression(config, key) !== undefined)) return false
  }
  return value == null || (typeof value === 'string' && !value.trim()) || (Array.isArray(value) && !value.length)
}

/** The kind of value whose dotted path this field accepts from Input. */
export function mappedPath(field: Field, config: Config, all: Field[]): 'array' | 'object' | undefined {
  const matches = field.mapObjectPath && Object.entries(field.mapObjectPath).every(([name, values]) =>
    values.includes(String(config[name] ?? all.find(f => f.name === name)?.default ?? '')))
  return matches ? 'object' : field.mapArrayPath ? 'array' : undefined
}

export function isVisible(field: Field, config: Config, all: Field[]): boolean {
  if (field.type === 'hidden') return false
  if (field.hideIf && Object.entries(field.hideIf).every(([key, options]) =>
    parameterExpression(config, key) === undefined && Array.isArray(options)
    && options.includes(String(config[key] ?? all.find(f => f.name === key)?.default ?? '')))) return false
  if (!field.showIf) return true
  const visibility = field.showIf
  const conditions: [string, unknown][] = typeof visibility.field === 'string'
    ? [[visibility.field, visibility.values]]
    : Object.entries(visibility)
  return conditions.every(([other, values]) => {
    if (parameterExpression(config, other) !== undefined) return true
    const source = all.find(f => f.name === other)
    if (other === 'resourceAction' && !source && Array.isArray(values)) {
      if (parameterExpression(config, 'resource') !== undefined) return true
      const resource = String(config.resource ?? all.find(f => f.name === 'resource')?.default ?? '')
      const operation = all.find(f => {
        if (f.name !== 'operation' && !f.name.endsWith('Operation')) return false
        const rule = f.showIf
        return rule && 'resource' in rule && Array.isArray(rule.resource) && rule.resource.includes(resource)
      })
      if (!operation) return false
      if (parameterExpression(config, operation.name) !== undefined) return true
      return values.includes(`${resource}.${String(config[operation.name] ?? operation.default ?? '')}`)
    }
    if (source?.dependsOn && config[other] === null) return false
    return Array.isArray(values) && values.includes(String(config[other] ?? source?.default ?? ''))
  })
}

export type PluginOption = Field & { optionGroup: string }

/** Optional static controls only. Required inputs and bindings stay in the main form. */
export function isPluginOption(f: Field): f is PluginOption {
  return typeof f.optionGroup === 'string' && !!f.optionGroup.trim()
    && f.runtimeExpression === false && !f.required && !f.runtimeType && !f.expression
    && !f.dependsOn && !f.confirmationFor && !f.lookup && !f.lookupVariants
    && (f.type === 'select' || f.type === 'number' || f.type === 'boolean')
}

/** Defaults for a newly placed node. */
export function defaultConfig(type: NodeType | undefined): Config {
  const config: Config = {}
  for (const f of fields(type)) {
    if (isPlugin(type) && isPluginOption(f)) continue
    const value = f.initial ?? f.default
    if (value !== undefined) config[f.name] = value
  }
  return config
}

type RoutingConfig = { rules?: { name?: string }[]; categories?: { name?: string }[]; fallback?: boolean }

export function isDatabaseNode(type: string | undefined) {
  return !!type && ['integration.postgres', 'integration.mysql', 'integration.mariadb', 'integration.mssql', 'integration.oracle'].includes(type)
}

/** SQL Server and Oracle include Row Exists and routines from v1. */
export function legacyDatabase(type: string | undefined, version = 1) {
  return isDatabaseNode(type) && type !== 'integration.mssql' && type !== 'integration.oracle' && version < 2
}

export function existsLoopHint(type: string) {
  return `Set Output to Filter to use ${type === 'core.kvStore' ? 'Key Exists' : 'Row Exists'} in a loop.`
}

/** Internal Table also has pagination ports that the server resolves. */
export function hasLocalExistsPorts(type: string | undefined) {
  return type === 'core.kvStore' || isDatabaseNode(type)
}

/** Behavior version that added the filter output to Row Exists; mirrors `row_exists::filter_version`. */
export function rowExistsFilterVersion(type: string | undefined) {
  if (type === 'core.kvStore') return 1
  if (type === 'core.internal_table') return 4
  if (!isDatabaseNode(type)) return undefined
  return type === 'integration.mssql' || type === 'integration.oracle' ? 2 : 3
}

export function supportsRowExistsFilter(type: string | undefined, version = 1) {
  const since = rowExistsFilterVersion(type)
  return since !== undefined && version >= since
}

/** Row Exists sends items to `true` and `false`, which a loop body rejects. */
export function rowExistsBranches(type: string | undefined, config: Config) {
  return rowExistsFilterVersion(type) !== undefined && config.operation === 'exists' && config.existsOutput !== 'filter'
}

export function rowExistsFilters(type: string | undefined, config: Config) {
  return rowExistsFilterVersion(type) !== undefined && config.operation === 'exists' && config.existsOutput === 'filter'
}

/** Output ports for a node; mirrors the server's `Node::output_ports`. */
export function hasRuntimePorts(type: NodeType | undefined) {
  return type?.dynamicOutputs && type.type !== 'core.approval' && type.type !== 'ai.classify' && type.type !== 'core.switch' && !hasLocalExistsPorts(type.type)
}

export function outputPorts(type: NodeType | undefined, config: Config, settings?: NodeSettings, runtimePorts?: string[]): string[] {
  let ports = runtimePorts ?? type?.outputs ?? [MAIN]
  if (type?.dynamicOutputs && !hasRuntimePorts(type)) {
    const cfg = config as RoutingConfig
    if (type.type === 'core.approval') {
      const review = config.review
      const keys = new Set<string>()
      if (review && typeof review === 'object' && 'outcomes' in review && Array.isArray(review.outcomes)) {
        for (const outcome of review.outcomes) {
          if (typeof outcome?.key === 'string' && /^[a-z][a-z0-9_]{0,31}$/.test(outcome.key)
              && !['approved', 'rejected', 'timeout', 'main', 'error', 'constructor', 'prototype'].includes(outcome.key)) keys.add(outcome.key)
        }
      }
      ports = ['approved', 'rejected', ...keys, 'timeout']
    } else if (type?.type === 'ai.classify') {
      ports = [...(cfg.categories ?? []).map((_, i) => String(i)), 'other']
    } else if (hasLocalExistsPorts(type.type)) {
      if (config.operation === 'exists' && !legacyDatabase(type.type, type.behaviorVersion)) {
        ports = config.existsOutput === 'filter' && supportsRowExistsFilter(type.type, type.behaviorVersion) ? [MAIN] : ['true', 'false']
      }
      else ports = isDatabaseNode(type.type) && config.operation === 'select' && config.pagination === true ? [MAIN, 'page'] : [MAIN]
    } else {
      ports = (cfg.rules ?? []).map((_, i) => String(i))
      if (cfg.fallback) ports.push('fallback')
    }
  }
  const main = settings?.onError === OnError.CONTINUE
    || (settings?.emitEmptySuccess && ports.some((port) => port !== ERROR))
  if (main && !ports.includes(MAIN)) ports = [...ports, MAIN]
  // A Link Out passes items on and has nothing to route to an error output.
  if (settings?.onError === OnError.ERROR_OUTPUT && type?.type !== LINK_OUT && !ports.includes(ERROR)) ports = [...ports, ERROR]
  return ports
}

export const LINK_OUT = 'core.linkOut'
export const LINK_IN = 'core.linkIn'

/** Ports that take an ordinary wire. The paired side of a link does not. */
export function wirePorts(type: NodeType | undefined, config: Config = {}) {
  return {
    inputs: type?.type === LINK_IN ? [] : inputPorts(type, config),
    outputs: type?.type === LINK_OUT ? [] : outputPorts(type, config),
  }
}

export function inputPorts(type: NodeType | undefined, config: Config = {}): string[] {
  if (!type) return [MAIN]
  if (type.type !== 'core.merge') return type.inputs
  const mode = config.mode
  const combine = mode === 'combineByPosition' || mode === 'combineByField'
  if (!combine && mode !== undefined && mode !== 'append' && mode !== 'chooseBranch') {
    return type.inputs
  }
  const raw = combine ? config.combineInputCount : config.inputCount
  const count = typeof raw === 'string' && /^\d+$/.test(raw) ? Number(raw) : raw
  if (typeof count !== 'number' || !Number.isInteger(count) || count < 2 || count > (combine ? 4 : 16)) return type.inputs
  return Array.from({ length: count }, (_, index) => `input${index + 1}`)
}

export function bypassPort(type: NodeType | undefined, config: Config, runtimePorts?: string[]) {
  if (!type || type.trigger || type.type === 'core.approval' || !inputPorts(type, config).length || (hasRuntimePorts(type) && !runtimePorts)) return undefined
  const declared = outputPorts(type, config, undefined, runtimePorts)
  return declared.includes(MAIN) ? MAIN : declared.find((port) => port !== ERROR)
}

export function portLabel(port: string, config: Config): string {
  if (port === MAIN) return ''
  if (/^\d+$/.test(port)) {
    if (config.routeBy) return routedValues(config)[Number(port)] || `Option ${Number(port) + 1}`
    const cfg = config as RoutingConfig
    const rule = (cfg.rules ?? cfg.categories)?.[Number(port)]
    return rule?.name || `Rule ${Number(port) + 1}`
  }
  if (port === 'fallback') return 'Fallback'
  if (port === ERROR) return 'Error'
  if (port === 'leftOnly') return 'Left only'
  if (port === 'equal') return 'Equal'
  if (port === 'changed') return 'Changed'
  if (port === 'rightOnly') return 'Right only'
  const input = /^input(\d+)$/.exec(port)
  return input ? `Input ${input[1]}` : port
}
