import type { Edge, Node } from '@xyflow/vue'
import type { InjectionKey } from 'vue'
import { port, type NodeData } from './convert'

export type Pins = Record<string, Record<string, unknown>[]>
export const pinActions: InjectionKey<{
  ports: (id: string) => string[]
  pinned: (id: string) => boolean
  edit: (id: string) => void
  /** Opens the node on its output. */
  show: (id: string) => void
  unpin: (id: string) => void
  /** Pins one port, or all of them together. */
  capture: (id: string, run: string, port?: string) => Promise<void>
}> = Symbol('draft pins')
export type LocalSource = { nodeId: string; port: string; toPort: string; items?: Record<string, unknown>[] }
export const pinLimit = 1024 * 1024
export const pinBytes = (pins: Pins) => new TextEncoder().encode(JSON.stringify(pins)).length
const object = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value)

export function parseItems(json: string): Record<string, unknown>[] {
  const items: unknown = JSON.parse(json)
  if (!Array.isArray(items) || !items.every(object)) throw Error('Use a JSON array of objects.')
  return items
}

export function readPins(json?: string): Pins {
  if (!json) return {}
  const data: unknown = JSON.parse(json)
  if (!object(data)) throw Error('Invalid pin map.')
  return Object.fromEntries(Object.entries(data).map(([key, value]) => {
    if (!Array.isArray(value) || !value.every(object)) throw Error('Invalid pinned items.')
    return [key, value]
  }))
}

/** The pinned items of each output port, in the shape the data panel shows. */
export function pinnedSources(nodeId: string, json?: string): LocalSource[] {
  try {
    return Object.entries(readPins(json)).map(([port, items]) => ({ nodeId, port, toPort: '', items }))
  } catch {
    return []
  }
}

export function validatePins(pins: Pins, ports: string[]) {
  if (Object.keys(pins).some(key => !ports.includes(key))) throw Error('The output ports have changed.')
  if (pinBytes(pins) > pinLimit) throw RangeError('Pinned data exceeds 1 MiB. Paste a smaller sample in Edit pinned data.')
  return Object.keys(pins).length ? JSON.stringify(pins) : ''
}

export async function capturePins(
  current: Pins, ports: string[], capture: string[],
  fetch: (port: string, remaining: number) => Promise<string>,
) {
  const next = { ...current }
  for (const key of capture) {
    next[key] = []
    const remaining = pinLimit - pinBytes(next) + 2
    if (remaining < 2) throw RangeError('Pinned data exceeds 1 MiB. Paste a smaller sample in Edit pinned data.')
    next[key] = parseItems(await fetch(key, remaining))
    validatePins(next, ports)
  }
  return next
}

export function planPins(nodes: Node<NodeData>[], edges: Edge[], trigger: string, target: string) {
  const byId = new Map(nodes.map(n => [n.id, n.data]))
  const incoming = new Map<string, Edge[]>()
  const outgoing = new Map<string, string[]>()
  for (const edge of edges) {
    if (!incoming.has(edge.target)) incoming.set(edge.target, [])
    incoming.get(edge.target)?.push(edge)
    if (!outgoing.has(edge.source)) outgoing.set(edge.source, [])
    outgoing.get(edge.source)?.push(edge.target)
  }
  const reachable = new Set([trigger])
  for (const id of reachable) for (const next of outgoing.get(id) ?? []) reachable.add(next)
  const parents = (id: string) => (incoming.get(id) ?? []).filter(e => reachable.has(e.source))
  const inputs = parents(target)
  const steps = new Set(inputs.map(e => e.source))
  const pins = new Map<string, Pins>()
  for (const id of steps) {
    const data = byId.get(id)
    if (data?.pinData && !data.disabled) {
      const values = readPins(data.pinData)
      if (Object.keys(values).length) {
        pins.set(id, values)
        continue
      }
    }
    for (const edge of parents(id)) steps.add(edge.source)
  }
  if (!pins.size) return
  const direct = pins.size === steps.size
  const sources: LocalSource[] = direct ? inputs.map(edge => ({
    nodeId: edge.source, port: port(edge.sourceHandle), toPort: port(edge.targetHandle),
    items: pins.get(edge.source)?.[port(edge.sourceHandle)],
  })) : []
  const signature = JSON.stringify([trigger, target, [...steps].map(id => {
    const data = byId.get(id)
    return [id, data?.type, data?.behaviorVersion, pins.has(id) ? data?.pinData : [data?.config, data?.settings, data?.disabled]]
  }), edges.filter(e => (e.target === target || steps.has(e.target)) && !pins.has(e.target) && reachable.has(e.source))
    .map(e => [e.source, port(e.sourceHandle), e.target, port(e.targetHandle)])])
  return { steps, pins, direct, sources, signature, needsTrigger: steps.has(trigger) && !pins.has(trigger) }
}
