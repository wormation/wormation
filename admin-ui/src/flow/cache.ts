import { create } from '@bufbuild/protobuf'
import { FlowSchema, type Flow } from '@/gen/wormation/v1/flow_pb'
import { nextNodeId, parseConfig, toGraph } from './convert'
import { checkReferences, isProcessingStep } from './extractStep'
import { inputPorts, outputPorts, type Config } from './schema'
import type { NodeType } from '@/gen/wormation/v1/flow_pb'
import { chainStart } from './itemLoop'
import { CACHE } from './frames'

const cacheReasons = new Map([
  ['access_check', 'This step needs a fresh access check. The chain ran normally.'],
  ['resumed', 'Resumed from saved steps without reusing or storing a result.'],
  ['run_identity', 'A step depends on the current run ID.'],
  ['step_errors', 'A step reported errors. Its result was not cached.'],
  ['binary_reference', 'The output references a file belonging to this run.'],
  ['outside_live_publication', 'Only top-level triggers on the current publication use live entries.'],
  ['outside_saved_draft', 'Save the draft and execute the full flow without pins, breakpoints or replay to use your manual cache.'],
  ['origin_policy', 'The server forbids reuse.'],
  ['vary_or_cookie', 'The response includes Vary or Set-Cookie.'],
  ['invalid_freshness', 'The server sent ambiguous or unsupported caching directives.'],
  ['not_public', 'The response lacks Cache-Control: public.'],
  ['no_max_age', 'The server did not specify max-age.'],
  ['expired', 'The response was already stale.'],
  ['too_large', 'The result exceeds 16 KiB.'],
  ['storage_busy', 'Cache storage was busy.'],
  ['storage', 'Cache storage could not save the results.'],
  ['generation_changed', 'The cache was cleared, access changed or the workflow was republished during execution.'],
  ['write_skipped', 'An entry could not be saved, for example because it expired, already exists or reached a quota.'],
])

export function cacheReason(code: string) {
  return cacheReasons.get(code) ?? 'Reuse was unavailable.'
}

// Hidden defaults are emitted by the HTTP editor even when their features
// are switched off. Keep the saved request unchanged when wrapping.
const allowedSettings = new Map<string, unknown>([
  ['method', 'GET'], ['authMode', 'none'], ['credential', ''], ['bodyType', 'none'],
  ['body', ''], ['contentType', ''], ['useRawData', false], ['failOnError', true],
  ['paginate', false], ['paginationNext', '/next'], ['paginationItems', '/results'],
  ['paginationMaxPages', 10], ['paginationMaxItems', 10000], ['paginationMaxBytes', 10485760],
  ['batching', 'off'], ['batchSize', 1], ['batchConcurrency', 5], ['batchPauseMs', 1000],
])

function eligibleSetting([key, value]: [string, unknown]) {
  if (['url', 'query', 'responseFormat'].includes(key)) return true
  if (key === 'timeoutSecs') return typeof value === 'number' && Number.isInteger(value) && value >= 1 && value <= 600
  if (key === 'headers' || key === 'bodyFields') return Array.isArray(value) && !value.length
  return allowedSettings.has(key) && allowedSettings.get(key) === value
}

export function cacheInputs(config: Config) {
  const inputs = new Set<string>()
  const query: unknown = config.query ?? []
  if (!Array.isArray(query)) throw new Error('Use individual query rows.')
  for (const row of query) {
    const pair: unknown = row
    if (!pair || typeof pair !== 'object' || Object.keys(pair).length !== 2 || !('name' in pair) || typeof pair.name !== 'string'
      || !pair.name.trim() || /[{}]/.test(pair.name) || !('value' in pair) || typeof pair.value !== 'string')
      throw new Error('Use literal query names and text values.')
    if (!/[{}]/.test(pair.value)) continue
    const field = /^\{\{\s*\$json\.([a-zA-Z_]\w{0,63})\s*\}\}$/.exec(pair.value)?.[1]
    if (!field || ['__proto__', 'constructor', 'prototype'].includes(field)) throw new Error('Use only {{ $json.field }} bindings in Cache.')
    inputs.add(field)
  }
  if (inputs.size > 16) throw new Error('Cache supports up to 16 inputs.')
  return [...inputs]
}

export function checkCacheReferences(flow: Flow, id: string, operation: 'wrapping' | 'unwrapping') {
  for (const node of flow.nodes) {
    if (node.id !== id) checkReferences(node, id, operation)
  }
}

export function lookupMode(config: Config) {
  return config.mode === 'lookup' || (config.mode === undefined && config.inputs !== undefined)
}

export function cacheStep(type: NodeType | undefined, config: Config, runtimePorts?: string[]) {
  return !!type && isProcessingStep(type)
    && !['core.respond', 'core.wait', 'core.approval', 'core.executeFlow', 'core.callPackageEntry'].includes(type.type)
    && inputPorts(type, config).includes('main') && outputPorts(type, config, undefined, runtimePorts).includes('main')
}

export function wrapCache(flow: Flow, ids: Set<string>) {
  const selected = flow.nodes.filter(n => ids.has(n.id))
  const incoming = flow.edges.filter(e => !ids.has(e.from) && ids.has(e.to))
  const outgoing = flow.edges.filter(e => ids.has(e.from) && !ids.has(e.to))
  const inner = flow.edges.filter(e => ids.has(e.from) && ids.has(e.to))
  const first = chainStart(flow, selected, incoming, inner, outgoing, 'Cache')
  if (incoming.length > 1 || incoming[0]?.fromPort === 'body' || inner.length !== ids.size - 1
    || toGraph(flow).nodes.some(n => ids.has(n.id) && n.parentId)) {
    throw new Error('Choose one connected chain outside other frames.')
  }
  for (const step of selected) {
    if (Object.keys(parseConfig(step.pinDataJson)).length) throw new Error(`Remove pins from “${step.name || step.id}” before wrapping.`)
    for (const node of flow.nodes) {
      if (!ids.has(node.id)) {
        checkReferences(node, step.id, 'wrapping')
        checkReferences(step, node.id, 'wrapping')
      }
    }
  }
  const frame = nextNodeId(CACHE, flow.nodes.map(n => n.id))
  const graph = create(FlowSchema, {
    id: flow.id, name: flow.name, enabled: flow.enabled, settings: flow.settings,
    nodes: [{ id: frame, type: CACHE, behaviorVersion: 1, x: first.x - 50, y: first.y - 66,
      configJson: JSON.stringify({ mode: 'preserve', ttlSeconds: 3600 }) },
    ...flow.nodes.map(n => n.id === outgoing[0]?.to ? { ...n, x: Math.max(n.x, first.x + 400 + (ids.size - 1) * 182) } : n)],
    edges: [{ from: frame, fromPort: 'body', to: first.id }, ...flow.edges.map(e => ({
      ...e, from: outgoing.includes(e) ? frame : e.from, to: incoming.includes(e) ? frame : e.to,
    }))],
  })
  return { graph, frame }
}

export function lookupInputs(request: Flow['nodes'][number] | undefined) {
  if (!request || request.type !== 'core.http' || request.behaviorVersion !== 2 || request.disabled
    || Object.keys(parseConfig(request.pinDataJson)).length || request.settings?.emitEmptySuccess)
    throw new Error('Choose an enabled HTTP Request v2 without pins or empty output overrides.')
  const c = parseConfig(request.configJson)
  if (typeof c.url !== 'string' || !URL.canParse(c.url) || !/^https:\/\/[^{}@?#]+$/i.test(c.url)
    || c.responseFormat !== 'json' || !Object.entries(c).every(eligibleSetting))
    throw new Error('Use a fixed public HTTPS GET with JSON response format, no authentication, headers, body, pagination or batching. Put parameters in Query.')
  const host = new URL(c.url).hostname.replace(/\.+$/, '')
  const localIPv4 = /^\d+\.\d+\.\d+\.\d+$/.test(host)
    && /^(?:127|10|0|192\.168|172\.(?:1[6-9]|2\d|3[01])|169\.254)\./.test(host)
  if (localIPv4 || /(^|\.)localhost$|^\[::1?\]$/.test(host))
    throw new Error('Cache requires a public destination.')
  return cacheInputs(c)
}
