import { create } from '@bufbuild/protobuf'
import { type VueWrapper, mount } from '@vue/test-utils'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { nextTick } from 'vue'

import { NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'

import NodePalette from './NodePalette.vue'
import { recentNodeTypes } from './recentNodes'

const nodeType = (type: string, displayName: string, category: string) =>
  create(NodeTypeSchema, { type, displayName, category })
const types = [
  nodeType('core.set', 'Edit Fields', 'Data'),
  nodeType('core.http', 'HTTP Request', 'Network'),
  nodeType('core.if', 'If', 'Flow'),
]

let palette: VueWrapper | undefined

function open() {
  palette?.unmount()
  palette = mount(NodePalette, { props: { types, hasTrigger: true }, attachTo: document.body })
  return palette
}
const header = (label: string) => palette!.findAll('.section-toggle').find((b) => b.text().includes(label))
const items = () => palette!.findAll('.palette-item').map((b) => b.text())
const highlighted = () => palette!.findAll('[data-active="true"]').map((b) => b.text())
const press = (key: string) => palette!.get('input').trigger('keydown', { key })

beforeEach(() => {
  // jsdom has no layout, so it does not implement scrolling.
  Element.prototype.scrollIntoView = () => {}
  localStorage.clear()
  recentNodeTypes.value = ['core.http', 'core.if']
})

afterEach(() => {
  palette?.unmount()
  palette = undefined
})

test('starts open with a count and is absent without recent nodes', async () => {
  open()
  expect(header('Recently used')!.attributes('aria-expanded')).toBe('true')
  expect(header('Recently used')!.get('.count').text()).toBe('2')
  expect(items()).toEqual([expect.stringContaining('HTTP Request'), expect.stringContaining('If')])
  recentNodeTypes.value = []
  await nextTick()
  expect(header('Recently used')).toBeUndefined()
})

test('remembers the collapsed state without touching opened categories', async () => {
  open()
  await header('Data')!.trigger('click')
  await header('Recently used')!.trigger('click')
  expect(items()).toEqual([expect.stringContaining('Edit Fields')])

  open()
  expect(header('Recently used')!.attributes('aria-expanded')).toBe('false')
  expect(header('Data')!.attributes('aria-expanded')).toBe('true')
  expect(items()).toEqual([expect.stringContaining('Edit Fields')])

  await header('Recently used')!.trigger('click')
  expect(items()).toHaveLength(3)
})

test('adding a node updates the count and keeps the section collapsed', async () => {
  open()
  await header('Recently used')!.trigger('click')
  recentNodeTypes.value = ['core.set', ...recentNodeTypes.value]
  await nextTick()
  expect(header('Recently used')!.get('.count').text()).toBe('3')
  expect(header('Recently used')!.attributes('aria-expanded')).toBe('false')
  expect(items()).toEqual([])
})

test('arrow keys skip collapsed recent nodes and toggling clears the highlight', async () => {
  open()
  await header('Data')!.trigger('click')
  await press('ArrowDown')
  expect(highlighted()).toEqual([expect.stringContaining('HTTP Request')])

  await header('Recently used')!.trigger('click')
  expect(highlighted()).toEqual([])
  await press('Enter')
  expect(palette!.emitted('add')).toBeUndefined()

  await press('ArrowDown')
  await press('Enter')
  expect(palette!.emitted('add')).toEqual([['core.set']])
})

test('searching preserves the collapsed state', async () => {
  open()
  await header('Recently used')!.trigger('click')
  await palette!.get('input').setValue('http')
  expect(header('Recently used')).toBeUndefined()
  expect(items()).toEqual([expect.stringContaining('HTTP Request')])
  await palette!.get('input').setValue('')
  expect(header('Recently used')!.attributes('aria-expanded')).toBe('false')
  expect(items()).toEqual([])
})

const forgejo = (version: string) => [['repository', 'Forgejo'], ['issues', 'Forgejo · Issues']].map(([kind, name]) =>
  nodeType(`tenantpkg.forgejo.forgejo.${kind}@${version}:abc`, `${name} · ${version}`, 'Integrations'))
const pluginHeader = () => palette!.findAll('.plugin-toggle').find((b) => b.text().includes('Forgejo'))
async function openPlugin(version = '1.0.0') {
  await open().setProps({ types: [...types, ...forgejo(version)] })
}

test('a plugin group starts collapsed and stays open across a remount and an upgrade', async () => {
  recentNodeTypes.value = []
  await openPlugin()
  expect(header('Integrations')!.get('.count').text()).toBe('2')
  await header('Integrations')!.trigger('click')
  expect(pluginHeader()!.attributes('aria-expanded')).toBe('false')
  expect(pluginHeader()!.attributes('title')).toBe('Forgejo · 1.0.0')
  expect(items()).toEqual([])
  await pluginHeader()!.trigger('click')
  expect(items()).toEqual(['Forgejo', 'Issues'])

  await openPlugin('2.0.0')
  expect(pluginHeader()!.attributes('aria-expanded')).toBe('true')
  await palette!.get('input').setValue('issues')
  expect(items()).toEqual(['Forgejo · Issues · 2.0.0'])
  await palette!.get('input').setValue('')
  expect(items()).toEqual(['Forgejo', 'Issues'])

  const issues = palette!.findAll('.palette-item')[1]!
  expect(issues.attributes('aria-label')).toBe('Forgejo · Issues · 2.0.0')
  await issues.trigger('click')
  expect(palette!.emitted('add')).toEqual([['tenantpkg.forgejo.forgejo.issues@2.0.0:abc']])
})

test('arrow keys skip a closed plugin group and toggling any section clears the highlight', async () => {
  recentNodeTypes.value = []
  await openPlugin()
  await header('Integrations')!.trigger('click')
  await press('ArrowDown')
  expect(highlighted()).toEqual([])
  await pluginHeader()!.trigger('click')
  await press('ArrowDown')
  await press('ArrowDown')
  expect(highlighted()).toEqual(['Issues'])
  await header('Data')!.trigger('click')
  expect(highlighted()).toEqual([])
  await press('ArrowDown')
  await pluginHeader()!.trigger('click')
  expect(highlighted()).toEqual([])
  await press('Enter')
  expect(palette!.emitted('add')).toBeUndefined()
})

test('the collapsed rail shows the same plugin groups', async () => {
  localStorage.setItem('rustmation.palette.collapsed', 'true')
  localStorage.setItem('rustmation.palette.openPackages', '["Integrations/tenantpkg.forgejo"]')
  await openPlugin()
  await palette!.get('[aria-label="Integrations"]').trigger('click')
  const popover = await vi.waitFor(() => {
    const found = document.querySelector('.plugin-toggle')?.closest('[data-side]')
    if (!found) throw Error('Missing popover')
    return found
  })
  expect(popover.querySelector('.plugin-toggle')?.getAttribute('aria-expanded')).toBe('true')
  expect([...popover.querySelectorAll('.palette-item')].map((b) => b.textContent?.trim())).toEqual(['Forgejo', 'Issues'])
})
