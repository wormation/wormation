import { expect, it } from 'vitest'
import { mappings } from './upgradeMappings'

it('allows only selected field moves without values, collisions or credential edits', () => {
  const config = JSON.stringify({ customerId: '{{ $json.SENTINEL }}', credential: 'secret', taken: 0 })
  const edits = new Map([['lookup', config]])
  const move = { index: 0, from: 'customerId', to: 'accountId' }
  const result = mappings(JSON.stringify([
    { ...move, index: 1 }, { ...move, from: 'credential' }, { ...move, to: 'taken' },
    { ...move, to: 'unknown' }, { ...move, value: 'override' }, move, move,
  ]), [{ nodeId: 'lookup', source: 'v1', target: 'v2' }], edits,
  (kind, name) => kind === 'v1' ? name === 'customerId' : ['accountId', 'taken'].includes(name))
  expect(result).toEqual([{ id: 'lookup', from: 'customerId', to: 'accountId' }])
  expect(edits.get('lookup')).toBe(config)
  expect(() => mappings('{}', [], edits, () => true)).toThrow()
})
