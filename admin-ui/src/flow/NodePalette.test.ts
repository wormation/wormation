import { create } from '@bufbuild/protobuf'
import { type VueWrapper, mount } from '@vue/test-utils'
import { afterEach, beforeEach, expect, test } from 'vitest'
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
