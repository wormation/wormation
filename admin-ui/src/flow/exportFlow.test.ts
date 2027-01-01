import { create, fromJsonString } from '@bufbuild/protobuf'
import { afterEach, expect, test, vi } from 'vitest'
import { toast } from 'vue-sonner'

import { FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { downloadFlow, portableFlow } from './exportFlow'

vi.mock('vue-sonner', () => ({ toast: { warning: vi.fn() } }))
afterEach(() => vi.unstubAllGlobals())

const flow = create(FlowSchema, {
  id: 'one', name: 'Größe / 1', enabled: true, folderId: 'folder', draftVersion: 4n, publishedVersion: 2n, icon: 'antenna',
  settings: { errorFlowId: 'handler', folder: 'Old', tags: ['a'] },
  nodes: [
    { id: 'start', type: 'trigger.start', configJson: '{ "a": 1 }', pinDataJson: '{"main":[{"id":7}]}' },
    { id: 'custom', type: 'devlink.example', configJson: '{"credential":"stored-id"}', disabled: true, x: 200 },
  ],
  edges: [{ from: 'start', to: 'custom' }],
})

test('keeps the graph, pins and credential references and drops stored state', () => {
  const { json, filename } = portableFlow(flow)
  expect(filename).toBe('Gr-e-1.json')
  expect(Object.keys(JSON.parse(json)).sort()).toEqual(['edges', 'name', 'nodes', 'settings'])
  const copy = fromJsonString(FlowSchema, json)
  expect(copy.settings).toMatchObject({ errorFlowId: '', folder: '', tags: ['a'] })
  expect(copy.nodes[0]).toMatchObject({ id: 'start', pinDataJson: '{"main":[{"id":7}]}' })
  expect(copy.nodes[1]).toMatchObject({ type: 'devlink.example', configJson: '{"credential":"stored-id"}', disabled: true, x: 200 })
  expect(copy.edges[0]).toMatchObject({ from: 'start', to: 'custom' })
  // Exporting an export changes nothing, so the editor and the flow list agree.
  expect(portableFlow({ ...copy, name: flow.name }).json).toBe(json)
  expect(flow.settings?.errorFlowId).toBe('handler')
})

test.each([true, false])('an exported agent asks before calling tools (text: %s)', text => {
  const tool = { name: 'lookup', kind: 'http', url: 'https://example.test', previewAutomatic: true }
  const configJson = JSON.stringify({ tools: text ? JSON.stringify([tool]) : [tool] })
  const agent = create(FlowSchema, { nodes: [{ id: 'a', type: 'ai.agent', configJson }] })
  const copy = fromJsonString(FlowSchema, portableFlow(agent).json)
  expect(copy.nodes[0].configJson).not.toContain('previewAutomatic')
  expect(copy.nodes[0].configJson).toContain('lookup')
  expect(agent.nodes[0].configJson).toBe(configJson)
})

test('directs drafts with pinned skills to the admin bundle exporter', async () => {
  const agent = create(FlowSchema, {
    nodes: [{ id: 'a', type: 'ai.agent', configJson: '{"skills":[{"name":"support","revision":1}]}' }],
  })
  await expect(downloadFlow(agent)).rejects.toThrow('Admin settings → Environments')
})

test('names an unnamed flow and warns about development plugins', async () => {
  expect(portableFlow(create(FlowSchema)).filename).toBe('flow.json')
  vi.stubGlobal('URL', { createObjectURL: () => 'blob:', revokeObjectURL: vi.fn() })
  const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => undefined)
  await downloadFlow(flow)
  expect(click).toHaveBeenCalledOnce()
  expect(toast.warning).toHaveBeenCalledWith(expect.stringContaining('development plugins'))
})
