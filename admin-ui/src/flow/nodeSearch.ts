// Ranked node-type search shared by the palette and the quick-add popup.
import type { NodeType } from '@/gen/wormation/v1/flow_pb'

import { insertionPorts } from './connections'
import { compareCategories } from './nodeCategories'
import { defaultConfig, hiddenFromPicker, wirePorts } from './schema'

/** [start, end) character ranges in the display name that matched the query. */
export type MatchRange = [number, number]
export type NodeMatch = { type: NodeType; score: number; ranges: MatchRange[] }
export type NodeGroup = { category: string; items: NodeMatch[] }
/** Ports the new node must offer for the connection being made. */
export type PortNeed = 'input' | 'output' | 'both'

/** Lower-cases and strips diacritics, keeping a map from each normalized char to its source index. */
export function normalize(text: string): { text: string; index: number[] } {
  let out = ''
  const index: number[] = []
  for (let i = 0; i < text.length; i++) {
    const plain = text[i]!.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase()
    for (const ch of plain) {
      out += ch
      index.push(i)
    }
  }
  return { text: out, index }
}

const tokens = (query: string) => normalize(query).text.split(/\s+/).filter(Boolean)

export function canProvide(type: NodeType, need: PortNeed | undefined): boolean {
  if (hiddenFromPicker(type)) return false
  if (!need) return true
  if (need === 'input') return !type.trigger && wirePorts(type).inputs.length > 0
  if (need === 'both') return !!insertionPorts(type, defaultConfig(type))
  return wirePorts(type, defaultConfig(type)).outputs.length > 0
}

function scoreToken(token: string, name: string, extra: { id: string; category: string; description: string }) {
  if (name.startsWith(token)) return { score: 100, at: 0 }
  const word = name.search(new RegExp(`(^|[^\\p{L}\\p{N}])${token.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`, 'u'))
  if (word >= 0) {
    const at = name.indexOf(token, word)
    return { score: 60, at }
  }
  const at = name.indexOf(token)
  if (at >= 0) return { score: 40, at }
  if (extra.id.includes(token)) return { score: 25 }
  if (extra.category.includes(token)) return { score: 15 }
  if (extra.description.includes(token)) return { score: 5 }
  return undefined
}

/**
 * Filters and ranks node types. Every query token must match the name, type ID, category or
 * description; name prefix matches rank highest. An empty query keeps all (filtered) types in
 * category order.
 */
export function searchNodeTypes(types: readonly NodeType[], query: string, need?: PortNeed): NodeMatch[] {
  const words = tokens(query)
  const matches: NodeMatch[] = []
  for (const type of types) {
    if (!canProvide(type, need)) continue
    if (!words.length) {
      matches.push({ type, score: 0, ranges: [] })
      continue
    }
    const name = normalize(type.displayName)
    const extra = {
      id: normalize(type.type).text,
      category: normalize(type.category).text,
      description: normalize(type.description).text,
    }
    let score = 0
    const ranges: MatchRange[] = []
    let ok = true
    for (const word of words) {
      const hit = scoreToken(word, name.text, extra)
      if (!hit) {
        ok = false
        break
      }
      score += hit.score
      if (hit.at !== undefined) {
        const start = name.index[hit.at]!
        const end = name.index[hit.at + word.length - 1]! + 1
        ranges.push([start, end])
      }
    }
    if (ok) matches.push({ type, score, ranges: mergeRanges(ranges) })
  }
  return matches.sort((a, b) =>
    b.score - a.score
    || compareCategories(a.type.category, b.type.category)
    || a.type.displayName.localeCompare(b.type.displayName))
}

function mergeRanges(ranges: MatchRange[]): MatchRange[] {
  const sorted = [...ranges].sort((a, b) => a[0] - b[0])
  const out: MatchRange[] = []
  for (const r of sorted) {
    const last = out[out.length - 1]
    if (last && r[0] <= last[1]) last[1] = Math.max(last[1], r[1])
    else out.push([r[0], r[1]])
  }
  return out
}

/** Groups matches by category in palette order, keeping the match order within a group. */
export function groupByCategory(matches: readonly NodeMatch[]): NodeGroup[] {
  const map = new Map<string, NodeMatch[]>()
  for (const match of matches) {
    const list = map.get(match.type.category)
    if (list) list.push(match)
    else map.set(match.type.category, [match])
  }
  return [...map.entries()]
    .sort(([a], [b]) => compareCategories(a, b))
    .map(([category, items]) => ({ category, items }))
}

/** Splits a name into plain and highlighted parts for rendering. */
export function highlightParts(text: string, ranges: readonly MatchRange[]): { text: string; match: boolean }[] {
  const parts: { text: string; match: boolean }[] = []
  let at = 0
  for (const [start, end] of ranges) {
    if (start > at) parts.push({ text: text.slice(at, start), match: false })
    parts.push({ text: text.slice(start, end), match: true })
    at = end
  }
  if (at < text.length) parts.push({ text: text.slice(at), match: false })
  return parts
}
