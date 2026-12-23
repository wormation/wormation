import { describe, expect, it } from 'vitest'

import { BRAND_ICONS } from './brand-icons'
import { findNodeIcon, nodeIcon } from './icons'
import manifest from './node-icons.json'

// Kinds that deliberately share a service glyph.
const FAMILIES = [
  ['integration.kafka', 'trigger.kafka'],
  ['integration.mqtt', 'trigger.mqtt'],
  ['integration.rabbitmq', 'trigger.rabbitmq'],
  ['integration.rss', 'trigger.rss'],
]

describe('node icons', () => {
  it('resolves every built-in node icon', () => {
    const missing = manifest.filter((node) => !findNodeIcon(node.icon))
    expect(missing).toEqual([])
  })

  it('gives each node kind its own icon outside shared service families', () => {
    const byIcon = new Map<string, string[]>()
    for (const node of manifest) byIcon.set(node.icon, [...(byIcon.get(node.icon) ?? []), node.kind])
    const shared = [...byIcon.values()].filter((kinds) => kinds.length > 1).map((kinds) => kinds.sort())
    expect(shared).toEqual(FAMILIES)
  })

  it('keeps service glyphs available to credentials and plugin descriptors', () => {
    const used = new Set(manifest.map((node) => node.icon))
    const services = Object.keys(BRAND_ICONS).filter((name) => !used.has(`brand:${name}`))
    expect(services).toEqual([
      'airtable', 'discord', 'forgejo', 'github', 'gitlab', 'gmail', 'google-sheets', 'notion', 'slack', 'telegram',
    ])
    for (const service of services) expect(findNodeIcon(`brand:${service}`)).toBeDefined()
  })

  it('falls back to a box for unknown names', () => {
    expect(nodeIcon('no-such-icon')).toBe(nodeIcon(undefined))
    expect(findNodeIcon('brand:no-such-brand')).toBeUndefined()
  })
})
