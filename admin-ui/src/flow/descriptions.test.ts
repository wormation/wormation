import { create, fromJsonString } from '@bufbuild/protobuf'
import { mount } from '@vue/test-utils'
import { expect, it } from 'vitest'
import { FlowSchema, NodeDescriptionSchema, NodeTypeSchema } from '@/gen/wormation/v1/flow_pb'
import { markdownPreview } from '@/lib/markdown'
import { fromGraph, toGraph } from './convert'
import { descriptionLayout } from './descriptionLayout'
import DescriptionPanel from './DescriptionPanel.vue'
import { draftDiff } from './draftDiff'
import { duplicateGraph } from './editorCommands'
import { portableFlow } from './exportFlow'
import { freshData } from './replaceNode'
import { markFlow } from './runSources'

const text = "  **Invoices** {{ $('a') }}  "
const description = create(NodeDescriptionSchema, { text, display: 'sticky' })

it('keeps literal Markdown on copies, replacement and file import without changing config or edges', () => {
  const flow = create(FlowSchema, { nodes: [
    { id: 'a', type: 'trigger.start', description },
    { id: 'b', type: 'core.note', configJson: '{"text":"separate"}', description },
    { id: 'c', type: 'tenantpkg.plugin', description: { text: '   ', display: 'hover' } },
  ] })
  const imported = fromJsonString(FlowSchema, portableFlow(flow).json)
  expect(imported.nodes[2].description).toBeUndefined()
  expect(imported.nodes.slice(0, 2)).toEqual(flow.nodes.slice(0, 2))
  const copy = duplicateGraph(imported, ['a', 'b', 'c'])
  expect(copy.nodes[0].description).toEqual(description)
  expect(copy.nodes[0].description).not.toBe(imported.nodes[0].description)
  const { nodes, edges } = toGraph(imported)
  expect(freshData(nodes[1].data, create(NodeTypeSchema, { type: 'core.noop' })).description).toEqual(description)
  expect(fromGraph(nodes, edges).edges).toEqual([])
  nodes[0].data.description = create(NodeDescriptionSchema, { text, display: 'hidden' })
  const hidden = create(FlowSchema, fromGraph(nodes, edges))
  expect(draftDiff(hidden, imported)).toEqual(['Node a: description differs'])
  expect(markFlow(hidden)).toEqual(markFlow(imported))
})

it('positions cards relative to their owners, avoids neighbors and omits collapsed children', () => {
  const { nodes } = toGraph(create(FlowSchema, { nodes: [
    { id: 'a', type: 'core.noop', description },
    { id: 'b', type: 'core.noop', y: -160 },
  ] }))
  const tiles = new Map(nodes.map(node => [node.id, node]))
  expect(descriptionLayout(tiles).get('a')?.x).toBeGreaterThan(108)
  nodes[1].position.x = 800
  const above = descriptionLayout(tiles).get('a')
  expect(above?.y).toBeLessThan(0)
  nodes[0].position.x = 100
  expect(descriptionLayout(tiles).get('a')).toEqual(above)
  nodes[0].hidden = true
  expect(descriptionLayout(tiles).size).toBe(0)
})

it('flattens Markdown for hover without splitting Unicode characters or displaying link targets', () => {
  expect(markdownPreview('**A**\n\n[B](https://example.org)\nC')).toBe('A B C')
  expect(markdownPreview('📦'.repeat(241))).toBe(`${'📦'.repeat(239)}…`)
})

it('keeps untrusted descriptions inert and read-only in a snapshot', () => {
  const view = mount(DescriptionPanel, { props: {
    description: create(NodeDescriptionSchema, { text: `${text}\n\n<img src=x> ![x](https://example.org) [x](javascript:alert(1))` }),
    readonly: true,
  } })
  expect(view.text()).toContain("{{ $('a') }}")
  expect(view.find('img, a, textarea, [contenteditable]').exists()).toBe(false)
  expect(view.get('fieldset').attributes('disabled')).toBeDefined()
  expect(view.get('input:checked').attributes('value')).toBe('hidden')
  view.unmount()
})
