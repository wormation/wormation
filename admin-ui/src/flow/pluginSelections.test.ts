import { expect, it } from 'vitest'
import { reactive } from 'vue'
import { type Field, setParameterExpression } from './schema'
import { hasPluginSelections, updatePluginSelections } from './pluginSelections'

const fields: Field[] = [{
  name: 'sku', type: 'string', label: 'SKU',
  lookupVariants: [{
    connection: 'shop', when: { operation: ['get'] },
    parents: ['scope', 'operation'].map(name => ({ name, label: name, optional: true })),
  }],
}]

it('retains the selection on the canvas across inspector mounts, isolated by config identity', () => {
  const picked = updatePluginSelections(fields, {}, { sku: 'A' }, 'sku', true)
  const canvas = reactive(picked)
  const revised = updatePluginSelections(fields, canvas, { ...canvas, limit: 3 }, 'limit')
  expect(hasPluginSelections(revised)).toBe(true)
  for (const name of ['scope', 'operation', 'credential']) {
    const changed = updatePluginSelections(fields, revised, { ...revised, [name]: 'other' }, name)
    expect(changed).not.toHaveProperty('sku')
    expect(hasPluginSelections(changed)).toBe(false)
  }
  expect(JSON.stringify(picked)).toBe('{"sku":"A"}')
  expect(hasPluginSelections({ ...canvas })).toBe(false)
})

it('keeps manual edits and expression mappings when the store changes', () => {
  const picked = updatePluginSelections(fields, {}, { sku: 'A' }, 'sku', true)
  const manual = updatePluginSelections(fields, picked, { sku: 'B' }, 'sku')
  const mapped = updatePluginSelections(fields, picked, setParameterExpression(picked, 'sku', '$json.sku'), 'sku')
  for (const current of [manual, mapped]) {
    expect(hasPluginSelections(current)).toBe(false)
    expect(updatePluginSelections(fields, current, { ...current, scope: 'all' }, 'scope'))
      .toEqual({ ...current, scope: 'all' })
  }
})
