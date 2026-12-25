import { create } from '@bufbuild/protobuf'
import { describe, expect, test } from 'vitest'

import { NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'

import { groupByCategory, searchNodeTypes } from './nodeSearch'
import { commonLabel, paletteSections } from './pluginGroups'
import { pluginRef } from './schema'

const node = (type: string, displayName: string, category = 'Integrations', extra = {}) =>
  create(NodeTypeSchema, { type, displayName, category, icon: 'globe', ...extra })
/** An installed plugin node, named the way the server does it. */
const plugin = (pkg: string, kind: string, name: string, version = '1.0.0', category?: string, extra = {}) =>
  node(`tenantpkg.${pkg}.${kind}@${version}:abc`, `${name} · ${version}`, category, extra)
const dev = (pkg: string, kind: string, name: string, version = '1.0.0') =>
  node(`devlink.${pkg}.${kind}`, `${name} · ${version}`)

const sections = (types: ReturnType<typeof node>[]) => paletteSections(groupByCategory(searchNodeTypes(types, '')), types)
const outline = (types: ReturnType<typeof node>[]) => Object.fromEntries(sections(types).map((s) => [s.category,
  s.rows.map((row) => row.kind === 'node' ? row.label : { [row.label]: row.items.map((i) => i.label) })]))
const group = (types: ReturnType<typeof node>[]) => {
  const row = sections(types).flatMap((s) => s.rows).find((r) => r.kind === 'plugin')
  if (row?.kind !== 'plugin') throw Error('Missing plugin group')
  return row
}

test('reads the package from a type ID', () => {
  expect(pluginRef('tenantpkg.google-drive.drive.upload@2.1.0-rc.1:ff')).toEqual({ source: 'tenantpkg', package: 'google-drive', version: '2.1.0-rc.1' })
  expect(pluginRef('devlink.forgejo.forgejo.wiki')).toEqual({ source: 'devlink', package: 'forgejo', version: undefined })
  expect(pluginRef('core.http')).toBeUndefined()
})

describe('grouping', () => {
  test('groups two nodes of a package, sorted among single and built-in nodes', () => {
    const types = [
      plugin('slack', 'slack.messages', 'Slack'), node('core.ssh', 'SSH'), node('core.s3', 'S3'),
      plugin('forgejo', 'forgejo.wiki', 'Forgejo · Wiki'), plugin('forgejo', 'forgejo.repository', 'Forgejo'),
      plugin('forgejo', 'forgejo.issues', 'Forgejo · Issues'),
    ]
    expect(outline(types)).toEqual({ Integrations: [{ Forgejo: ['Forgejo', 'Issues', 'Wiki'] }, 'S3', 'Slack · 1.0.0', 'SSH'] })
    expect(sections(types)[0]?.count).toBe(6)
  })

  test('applies per category and keeps the label of the whole package', () => {
    expect(outline([
      plugin('acme', 'new', 'Acme Trigger', '1.0.0', 'Triggers', { trigger: true }),
      plugin('acme', 'a', 'Acme Data Read'), plugin('acme', 'b', 'Acme Data Write'),
    ])).toEqual({ Triggers: ['Acme Trigger · 1.0.0'], Integrations: [{ Acme: ['Data Read', 'Data Write'] }] })
  })

  test('ignores nodes that cannot be added', () => {
    expect(outline([
      plugin('jira', 'issues', 'Jira Issues'),
      plugin('jira', 'old', 'Old', '1.0.0', 'Integrations', { configSchemaJson: '{"hiddenFromPicker":true}' }),
    ])).toEqual({ Integrations: ['Jira Issues · 1.0.0'] })
  })

  test('separates installed packages from development links', () => {
    const rows = sections([
      plugin('jira', 'issues', 'Jira Issues'), plugin('jira', 'releases', 'Jira Releases'),
      dev('jira', 'issues', 'Jira Issues'), dev('jira', 'releases', 'Jira Releases'),
    ])[0]!.rows
    expect(rows.map((r) => r.kind === 'plugin' && [r.id, r.dev, r.version, r.items.length]).sort()).toEqual([
      ['devlink.jira', true, '1.0.0', 2], ['tenantpkg.jira', false, '1.0.0', 2],
    ])
  })

  test('keeps versions on the nodes only when several are enabled', () => {
    const row = group([plugin('slack', 'm', 'Slack', '1.10.0'), plugin('slack', 'm', 'Slack', '1.9.0')])
    expect(row.version).toBe('')
    expect(row.items.map((i) => i.label)).toEqual(['Slack · 1.9.0', 'Slack · 1.10.0'])
  })
})

describe('labels', () => {
  test.each([
    [['Forgejo · Issues', 'Forgejo · Wiki', 'Forgejo'], 'Forgejo'],
    [['Jira Issues', 'Jira Releases'], 'Jira'],
    [['Acme: Read', 'Acme: Write'], 'Acme'],
    [['Google Drive Upload', 'Google Drive Download'], 'Google Drive'],
    [['GitHub', 'GitLab'], ''],
  ])('finds the shared words of %j', (names, label) => {
    expect(commonLabel(names)).toBe(label)
  })

  test('falls back to the package ID without cutting into words', () => {
    const row = group([plugin('git', 'a', 'GitHub'), plugin('git', 'b', 'gitea')])
    expect(row.label).toBe('git')
    expect(row.items.map((i) => i.label).sort()).toEqual(['GitHub', 'gitea'])
  })

  test('removes prerelease versions, also from development links', () => {
    for (const make of [plugin, dev]) {
      const row = group([make('n8n', 'api', 'n8n', '2.0.0-rc.1+5'), make('n8n', 'tables', 'n8n · Tables', '2.0.0-rc.1+5')])
      expect([row.label, row.version, row.items.map((i) => i.label)]).toEqual(['n8n', '2.0.0-rc.1+5', ['n8n', 'Tables']])
    }
  })
})

test('uses the shared icon, or a package icon when the nodes differ', () => {
  const glyph = (d: string) => ({ viewBox: '0 0 1 1', attrs: {}, children: [{ tag: 'path', attrs: { d }, children: [] }] })
  const pair = (a: object, b: object) => group([
    plugin('x', 'a', 'X A', '1.0.0', 'Integrations', a), plugin('x', 'b', 'X B', '1.0.0', 'Integrations', b),
  ])
  expect(pair({}, {}).icon).toBe('globe')
  expect(pair({}, { icon: 'server' }).icon).toBe('package')
  expect(pair({ customIcon: glyph('M0 0') }, { customIcon: glyph('M0 0') }).glyph).toBeDefined()
  expect(pair({ customIcon: glyph('M0 0') }, { customIcon: glyph('M1 1') })).toMatchObject({ icon: 'package', glyph: undefined })
})
