import { Building2, Package, Table2, Workflow } from '@lucide/vue'
import type { Component } from 'vue'

import aliases from './aliases.json'
import emoji from './emoji.json'

export const fallbackGlyphs = { 'building-2': Building2, package: Package, 'table-2': Table2, workflow: Workflow }
export type IconFallback = keyof typeof fallbackGlyphs

const aliasIds: Readonly<Record<string, string | undefined>> = aliases
const glyphGroups = import.meta.glob<Record<string, Component>>('./glyphs/*.ts', { import: 'default' })
const emojiGlyphs = new Set(Object.values(emoji).flat().map(([glyph]) => glyph))

export function canonicalIconId(id: string): string {
  return Object.hasOwn(aliasIds, id) ? aliasIds[id] ?? id : id
}

export function emojiGlyph(id: string): string | undefined {
  if (!id.startsWith('emoji:')) return
  const glyph = id.slice('emoji:'.length)
  return emojiGlyphs.has(glyph) ? glyph : undefined
}

export async function loadGlyph(id: string): Promise<Component | undefined> {
  if (!/^[a-z0-9][a-z0-9-]*$/.test(id)) return
  const group = await glyphGroups[`./glyphs/${id[0]}.ts`]?.()
  return group && Object.hasOwn(group, id) ? group[id] : undefined
}
