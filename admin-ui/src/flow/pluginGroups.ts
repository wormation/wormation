// Groups the nodes of one plugin package within a palette category.
import { equals } from '@bufbuild/protobuf'

import { type IconGlyph, IconGlyphSchema, type NodeType } from '@/gen/wormation/v1/flow_pb'

import { type NodeGroup, type NodeMatch, canProvide } from './nodeSearch'
import { type PluginRef, pluginRef } from './schema'

export type GroupedNode = { match: NodeMatch; label: string }
export type PluginGroup = {
  kind: 'plugin'
  /** Identifies the package, not its version, so an upgrade keeps the open state. */
  id: string
  label: string
  dev: boolean
  /** Empty when several versions are enabled; the nodes then show their own. */
  version: string
  icon: string
  glyph?: IconGlyph
  items: GroupedNode[]
}
export type PaletteRow = { kind: 'node'; label: string; match: NodeMatch } | PluginGroup
export type PaletteSection = { category: string; count: number; rows: PaletteRow[] }

const SEPARATORS = /^[\s·:|/–—-]+|[\s·:|/–—-]+$/g
// The type of a development link has no version, only its display name does.
const VERSION = / · (\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?)$/

const packageId = (ref: PluginRef) => `${ref.source}.${ref.package}`

/** Splits off the version that the server appends to plugin display names. */
function nameAndVersion(type: NodeType, ref: PluginRef): { name: string; version: string } {
  const version = ref.version ?? VERSION.exec(type.displayName)?.[1] ?? ''
  const suffix = ` · ${version}`
  const name = version && type.displayName.endsWith(suffix)
    ? type.displayName.slice(0, -suffix.length)
    : type.displayName
  return { name, version }
}

/** The longest run of whole leading words that all names share. */
export function commonLabel(names: readonly string[]): string {
  const [first = [], ...rest] = names.map((name) => name.split(/\s+/))
  let count = 0
  while (count < first.length && rest.every((words) => words[count] === first[count])) count++
  return first.slice(0, count).join(' ').replace(SEPARATORS, '')
}

function shortLabel(name: string, group: string): string {
  const text = name.replace(/\s+/g, ' ')
  const rest = text.startsWith(group) ? text.slice(group.length) : ''
  // Only cut between words: a package ID used as the label may be part of a longer word.
  return /^[\p{L}\p{N}]/u.test(rest) ? name : rest.replace(SEPARATORS, '') || name
}

/**
 * Collapses two or more nodes of a package within a category into one group. `types` is the whole
 * catalog: a package has the same label in each category.
 */
export function paletteSections(groups: readonly NodeGroup[], types: readonly NodeType[]): PaletteSection[] {
  const names = new Map<string, string[]>()
  for (const type of types) {
    const ref = pluginRef(type.type)
    if (!ref || !canProvide(type, undefined)) continue
    const id = packageId(ref)
    names.set(id, [...names.get(id) ?? [], nameAndVersion(type, ref).name])
  }

  return groups.map(({ category, items }) => {
    const packages = new Map<string, { ref: PluginRef; items: NodeMatch[] }>()
    const rows: PaletteRow[] = []
    const plain = (match: NodeMatch) => rows.push({ kind: 'node', label: match.type.displayName, match })
    for (const match of items) {
      const ref = pluginRef(match.type.type)
      if (!ref) {
        plain(match)
        continue
      }
      const entry = packages.get(packageId(ref))
      if (entry) entry.items.push(match)
      else packages.set(packageId(ref), { ref, items: [match] })
    }
    for (const [id, { ref, items }] of packages) {
      if (items.length < 2) items.forEach(plain)
      else rows.push(pluginGroup(id, ref, items, commonLabel(names.get(id) ?? []) || ref.package))
    }
    return { category, count: items.length, rows: rows.sort((a, b) => a.label.localeCompare(b.label)) }
  })
}

function pluginGroup(id: string, ref: PluginRef, matches: NodeMatch[], label: string): PluginGroup {
  const nodes = matches.map((match) => ({ match, ...nameAndVersion(match.type, pluginRef(match.type.type) ?? ref) }))
  const versions = new Set(nodes.map((node) => node.version))
  const first = matches[0]!.type
  const sameIcon = matches.every(({ type }) => type.icon === first.icon && sameGlyph(type.customIcon, first.customIcon))
  return {
    kind: 'plugin',
    id,
    label,
    dev: ref.source === 'devlink',
    version: versions.size === 1 ? nodes[0]!.version : '',
    icon: sameIcon ? first.icon : 'package',
    glyph: sameIcon ? first.customIcon : undefined,
    items: nodes
      .sort((a, b) => Number(b.name === label) - Number(a.name === label)
        || shortLabel(a.name, label).localeCompare(shortLabel(b.name, label))
        || a.version.localeCompare(b.version, undefined, { numeric: true }))
      .map(({ match, name, version }) => ({
        match,
        label: shortLabel(name, label) + (versions.size > 1 && version ? ` · ${version}` : ''),
      })),
  }
}

function sameGlyph(a?: IconGlyph, b?: IconGlyph) {
  return a && b ? equals(IconGlyphSchema, a, b) : a === b
}
