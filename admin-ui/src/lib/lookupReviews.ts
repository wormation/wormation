import type { PluginVersion } from '@/gen/wormation/v1/plugin_pb'

interface LookupReview {
  title: string
  description: string
  group?: string
}

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function only(value: unknown, keys: string[]): value is Record<string, unknown> {
  return record(value) && Object.keys(value).every(key => keys.includes(key))
}

function literal(value: unknown): value is string {
  return typeof value === 'string' && !/[\p{Cc}\p{Bidi_Control}]|\{\{/u.test(value)
}

function pointer(value: unknown): value is string {
  return literal(value) && (value === '' || value.startsWith('/')) && !/~(?![01])/.test(value)
}

function field(value: unknown): value is string {
  return typeof value === 'string' && /^\w{1,64}$/.test(value)
    && !['credential', 'constructor', 'prototype', '__proto__'].includes(value)
}

export function plainLabel(value: string) {
  return value.replace(/\p{Bidi_Control}/gu, '')
}

// Render only declarations we can explain in full. The host validates the
// descriptor at installation; a newer server may know options this UI doesn't.
function describe(d: unknown, label: (name: string) => string): string | undefined {
  if (!only(d, ['path', 'query', 'search', 'page', 'items', 'within', 'label', 'value', 'detail', 'target', 'connection', 'when', 'scope', 'inherit', 'publicHost', 'mapValues', 'bodyMiB'])
    || !literal(d.path) || !/^\/(?:[\w.~-]+|\{\w+\})(?:\/(?:[\w.~-]+|\{\w+\}))*$/.test(d.path)
    || d.path.includes('..') || d.path.split('/').includes('.')
    || !pointer(d.items) || !pointer(d.value) || ('detail' in d && !pointer(d.detail))
    || !Array.isArray(d.label) || !d.label.length || d.label.length > 2 || !d.label.every(pointer)) return

  const params = new Set<string>()
  function param(name: unknown): name is string {
    if (typeof name !== 'string' || name.length > 64 || !/^[\w.-]+(?:\[[\w.-]+\]){0,8}$/.test(name)
      || [...params].some(p => name === p || name.startsWith(`${p}[`) || p.startsWith(`${name}[`))) return false
    params.add(name)
    return params.size <= 8
  }
  const sends: string[] = []
  const conditions: string[] = []
  let origin = ''
  if ('publicHost' in d) {
    if (!literal(d.publicHost) || d.publicHost.length > 253 || !/\.[a-z]{2,63}$/.test(d.publicHost)
      || !d.publicHost.split('.').every(s => /^[a-z0-9-]{1,63}$/.test(s) && !s.startsWith('-') && !s.endsWith('-'))
      || ['target', 'page', 'search', 'within'].some(k => k in d)
      || ('mapValues' in d && (d.mapValues !== true || !/^\/[^/~]+$/.test(d.items)))
      || ('bodyMiB' in d && d.bodyMiB !== 2 && !(d.bodyMiB === 10 && d.mapValues === true))) return
    origin = `https://${d.publicHost}`
    conditions.push(`Public, no credential · ${d.bodyMiB ?? 2} MiB maximum`)
  } else if ('bodyMiB' in d || 'mapValues' in d) return
  if ('target' in d) {
    const connections: unknown[] = Array.isArray(d.connection) ? d.connection : [d.connection]
    if (!field(d.target) || !connections.length || !connections.every(field)
      || !record(d.when) || !Object.keys(d.when).length) return
    conditions.push(`connection type ${connections.join(' or ')}`)
    for (const [k, values] of Object.entries(d.when)) {
      if (!field(k) || !Array.isArray(values) || !values.length || !values.every(literal)) return
      conditions.push(`${label(k)}: ${values.map(v => JSON.stringify(v)).join(' or ')}`)
    }
    if ('scope' in d) {
      if (!field(d.scope)) return
      if ('inherit' in d) {
        if (!field(d.inherit) || !d.path.split('/').includes(`{${d.scope}}`)) return
        conditions.push(`${label(d.scope)}: blank uses connection field ${d.inherit}, / omits the segment`)
      } else conditions.push(`${label(d.scope)} must be blank`)
    } else if ('inherit' in d) return
  } else if (['connection', 'when', 'scope', 'inherit'].some(k => k in d)) return
  for (const [, name] of d.path.matchAll(/\{(\w+)\}/g)) {
    if (!field(name)) return
    sends.push(label(name))
  }
  if ('query' in d) {
    if (!record(d.query)) return
    for (const [key, spec] of Object.entries(d.query)) {
      if (!param(key)) return
      if (only(spec, ['value']) && literal(spec.value)) sends.push(`${key}=${JSON.stringify(spec.value)}`)
      else if (only(spec, ['field', 'optional']) && field(spec.field)
        && (!('optional' in spec) || typeof spec.optional === 'boolean')) {
        sends.push(`${key}=${label(spec.field)}${spec.optional ? ' (optional)' : ''}`)
      } else return
    }
  }
  if ('search' in d) {
    if (!param(d.search)) return
    sends.push(`${d.search}=search text`)
  }
  if ('page' in d) {
    if (only(d.page, ['param', 'size']) && param(d.page.param)) {
      sends.push(`${d.page.param}=page number`)
      if ('size' in d.page) {
        if (!param(d.page.size)) return
        sends.push(`${d.page.size}=25`)
      }
    } else if (only(d.page, ['cursor', 'next']) && param(d.page.cursor) && pointer(d.page.next)) {
      sends.push(`${d.page.cursor}=cursor from ${d.page.next || 'root'}`)
    } else return
  }
  const parts = [...conditions, `GET ${origin}${d.path}`]
  if (sends.length) parts.push(`sends ${sends.join(', ')}`)
  parts.push(`reads ${d.mapValues ? 'object values at ' : ''}${d.items || 'root array'}`)
  if ('within' in d) {
    if (!only(d.within, ['match', 'field', 'items']) || !field(d.within.field)
      || !pointer(d.within.match) || !pointer(d.within.items)) return
    parts.push(`where ${d.within.match || 'row'} matches ${label(d.within.field)}, reads ${d.within.items || 'row'}`)
  }
  parts.push(`shows ${d.label.map(p => p || 'row').join(' or ')}${typeof d.detail === 'string' ? `, ${d.detail || 'row'}` : ''}`,
    `stores ${d.value || 'row'}`)
  return parts.join(' · ')
}

export function operationKey({ kind, operation }: { kind: string; operation: string }) {
  return JSON.stringify([kind, operation])
}

export function lookupReviews(plugin: PluginVersion): Map<string, LookupReview> {
  const reviews = new Map<string, LookupReview>()
  if (!plugin.lookupsJson) return reviews
  let kinds: unknown
  try { kinds = JSON.parse(plugin.lookupsJson) } catch { return reviews }
  if (!record(kinds)) return reviews
  const alternatives = new Set(plugin.operations.filter(op => op.operation === 'http-alternative').map(op => op.kind))
  for (const [kind, data] of Object.entries(kinds)) {
    if (!record(data) || !record(data.routes) || !record(data.labels)) continue
    const labels = data.labels
    const label = (name: string) => {
      const text = labels[name]
      return typeof text === 'string' ? `${plainLabel(text)} (${name})` : name
    }
    const connection = plugin.credentialRequests.find(r => r.id && r.id === data.connectionType)
    const scope = connection && !alternatives.has(kind) ? connection : undefined
    for (const [name, route] of Object.entries(data.routes)) {
      if (!field(name)) continue
      const description = describe(route, label)
      if (!description) continue
      const target = record(route) && field(route.target) ? route.target : name
      const review: LookupReview = {
        title: `Look up ${label(target)}`,
        description: record(route) && route.publicHost ? description
          : `${description} · ${scope ? plainLabel(scope.label) : 'Selected node connection'}`,
      }
      if (scope) {
        // Sort object keys recursively. Preserve array order, types and all
        // declaration fields. Publisher labels have no bearing on equivalence.
        review.group = JSON.stringify([scope.id, name, route], (_, v: unknown) =>
          record(v) ? Object.fromEntries(Object.keys(v).sort().map(k => [k, v[k]])) : v)
      }
      reviews.set(operationKey({ kind, operation: `choices:${name}` }), review)
    }
  }
  return reviews
}
