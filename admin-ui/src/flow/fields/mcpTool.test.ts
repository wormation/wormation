import { expect, test } from 'vitest'
import { pinnedTool, sameContract, withRequired } from './mcpTool'

const schema = { type: 'object', required: ['id', 'due date'], properties: { id: {}, 'due date': {}, note: {} } }

test('adds only missing required arguments and keeps entered values', () => {
  expect(JSON.parse(withRequired('{}', schema) ?? '')).toEqual({ id: '{{ $json.id }}', 'due date': '{{ $json["due date"] }}' })
  expect(JSON.parse(withRequired('{"id":7,"note":"x"}', schema) ?? '')).toEqual({ id: 7, note: 'x', 'due date': '{{ $json["due date"] }}' })
  expect(withRequired({ id: 1, 'due date': 2 }, schema)).toBeUndefined()
  expect(withRequired('{{ $json }}', schema)).toBeUndefined()
  expect(withRequired(undefined, { type: 'object' })).toBeUndefined()
})

test('compares contracts regardless of key order and the read-only hint', () => {
  const tool = pinnedTool({ name: 'lookup', description: 'Find', schema: { type: 'object', required: ['id'] }, readOnlyHint: true })
  if (!tool) throw new Error('Expected a pinned tool')
  expect(sameContract(tool, { name: 'lookup', description: 'Find', schema: { required: ['id'], type: 'object' } })).toBe(true)
  expect(sameContract(tool, { ...tool, description: 'Find a ticket' })).toBe(false)
  expect(pinnedTool({ name: 'lookup' })).toBeUndefined()
  expect(pinnedTool('lookup')).toBeUndefined()
})
