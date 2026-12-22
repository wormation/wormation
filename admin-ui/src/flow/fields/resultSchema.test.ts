import { expect, it } from 'vitest'
import { decodeSchema, inferResultSchema, readResultSchema, resultFields, writeResultSchema } from './resultSchema'

it('preserves nested objects, lists, descriptions, choices and closed contracts in both storage formats', () => {
  const schema = {
    type: 'object', additionalProperties: false,
    properties: {
      status: { type:'string', description:'Order status', enum:['pending','ready'] },
      items: { type:'array', items:{ type:'object', properties:{ qty:{ type:'integer' } }, required:['qty'] } },
      buyer: { type:'object', properties:{ name:{ type:'string' } } },
    },
    required:['status'],
  }
  for (const original of [schema, JSON.stringify(schema)]) {
    const parsed = readResultSchema(original)
    if ('error' in parsed) throw new Error(parsed.error)
    const result = writeResultSchema(original, parsed.fields)
    expect(typeof result).toBe(typeof original)
    expect(decodeSchema(result)).toEqual(schema)
  }
})

it('leaves unrepresentable or invalid schemas for the JSON editor', () => {
  for (const property of [{ type:'string', title:'Keep' },{ type:'number', enum:[1] },{ type:'array', items:{ type:'string', enum:['a'] } }]) {
    expect(readResultSchema({ type:'object', properties:{ field:property } })).toHaveProperty('error')
  }
  expect(readResultSchema('{')).toHaveProperty('error')
})

it('infers types without copying values and offers paths at each node’s output root', () => {
  const schema = inferResultSchema('{"ticket":{"closed":true,"id":777},"tags":["test-tag"]}')
  expect(JSON.stringify(schema)).not.toMatch(/777|test-tag/)
  expect(resultFields('ai.agent',schema)).toContainEqual({ path:['result','ticket','id'],type:'integer' })
  expect(resultFields('ai.extract',JSON.stringify(schema))).toContainEqual({ path:['ticket','closed'],type:'boolean' })
  expect(resultFields('core.code',schema)).toEqual([])
  expect(() => inferResultSchema('{"ticket":null}')).toThrow()
})
