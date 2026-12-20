import { expect, it } from 'vitest'
import { changeChoice, filteredField, isVisible, searchChoices, type Field } from './schema'

const action: Field = {
  type: 'select', label: 'Operation', name: 'operation', dependsOn: 'resource', searchable: true,
  options: [
    { value: 'list', label: 'List', parents: ['issues', 'pulls'] },
    { value: 'open', label: 'Open request', parents: ['pulls'], aliases: ['PR'] },
    { value: '', label: 'None', parents: ['pulls'] },
    { value: 'legacy', label: 'Old action', parents: ['issues'], disabled: true },
  ],
}
const all: Field[] = [
  { type: 'select', name: 'resource', label: 'Resource', default: 'issues' },
  action,
  { type: 'boolean', name: 'approved', label: 'Confirm', confirmationFor: 'operation' },
]
it('filters by parent before matching every word in labels, aliases and values', () => {
  const options = filteredField(action, { resource: 'pulls' }, all).options ?? []
  expect(options.map(o => o.value)).toEqual(['list', 'open', ''])
  expect(searchChoices(options, 'pR  req OPEN').map(o => o.value)).toEqual(['open'])
  expect(searchChoices(filteredField(action, {}, all).options ?? [], 'PR')).toEqual([])
})
it('preserves shared choices and mappings, clears invalid choices and confirmations only on edits', () => {
  const saved = { resource: 'pulls', operation: 'open', approved: true, branch: '{{ $json.branch }}' }
  const next = changeChoice(all, saved, 'resource', 'issues')
  expect(next).toEqual({ resource: 'issues', branch: saved.branch, operation: null })
  expect(saved.operation).toBe('open')
  expect(isVisible({ ...all[2], showIf: { operation: ['open'] } }, next, [{ ...action, default: 'open' }])).toBe(false)
  expect(changeChoice(all, saved, 'operation', 'list')).not.toHaveProperty('approved')
  expect(changeChoice(all, { operation: 'list' }, 'resource', 'pulls').operation).toBe('list')
  expect(changeChoice(all, { operation: '' }, 'resource', 'pulls').operation).toBe('')
  expect(changeChoice(all, { operation: 'legacy' }, 'resource', 'issues').operation).toBeNull()
})
