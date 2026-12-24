import { create } from '@bufbuild/protobuf'
import { expect, it } from 'vitest'

import { FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { nodeIdProblem, renamedNodes } from './nodeId'

it('accepts readable IDs and explains invalid ones', () => {
  const taken = ['http1', 'note1']
  for (const id of ['createCampaign', 'a', 'a_1-b', 'HTTP1', 'a'.repeat(64)]) {
    expect(nodeIdProblem(id, 'http1', taken), id).toBeUndefined()
  }
  for (const id of ['', 'http1', '1a', '_a', 'a b', 'a.b', 'é', 'note1', 'a'.repeat(65)]) {
    expect(nodeIdProblem(id, 'http1', taken), id).toBeTruthy()
  }
})

it('recognizes a changed ID but not a replacement', () => {
  const flow = (nodes: { id: string; type: string; x?: number }[]) => create(FlowSchema, { nodes })
  const base = flow([{ id: 'a', type: 'core.set', x: 1 }, { id: 'b', type: 'core.http', x: 2 }])
  expect(renamedNodes(base, flow([{ id: 'c', type: 'core.set', x: 1 }, { id: 'b', type: 'core.http', x: 2 }])))
    .toEqual([{ from: 'a', to: 'c' }])
  expect(renamedNodes(base, flow([{ id: 'c', type: 'core.log', x: 1 }, { id: 'b', type: 'core.http', x: 2 }]))).toEqual([])
  expect(renamedNodes(base, base)).toEqual([])
})
