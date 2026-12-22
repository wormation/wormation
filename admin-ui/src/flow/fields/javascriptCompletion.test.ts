import { CompletionContext, type CompletionResult } from '@codemirror/autocomplete'
import { javascript } from '@codemirror/lang-javascript'
import { EditorState } from '@codemirror/state'
import { EditorView } from '@codemirror/view'
import { create } from '@bufbuild/protobuf'
import { expect, it } from 'vitest'

import { ExpressionFunctionSchema } from '@/gen/wormation/v1/flow_pb'
import { dataFields } from '../dataMapping'
import contract from './codeContract.json'
import type { CodeMode } from './codeScope'
import { javascriptCompletion } from './javascriptCompletion'

const items = [{ name: 'secret-value', 'a-"b': 123, address: { city: 'secret-city' }, tags: [{ label: 'secret-tag' }] }]
const fields = dataFields(items, false, '')
const functions = [create(ExpressionFunctionSchema, { name: 'upper', signature: 'upper(text)', description: 'Uppercase text' })]

/** `|` marks the cursor. */
async function complete(text: string, mode: CodeMode = 'all', { sample = fields, load = () => Promise.resolve({ functions }), explicit = true } = {}) {
  const pos = text.indexOf('|')
  const state = EditorState.create({ doc: text.replace('|', ''), extensions: javascript() })
  const context = new CompletionContext(state, pos, explicit)
  const results = await Promise.all(javascriptCompletion(() => ({ mode, fields: sample }), load).map(source => source(context)))
  const found = results.filter((result): result is CompletionResult => !!result)
  const options = found.flatMap(result => [...result.options])
  expect(JSON.stringify(options)).not.toContain('secret')
  return { found, options, labels: options.map(({ label }) => label), state }
}

it('offers injected names for the mode', async () => {
  const all = await complete('|')
  expect(all.labels).toEqual(expect.arrayContaining(['items', 'fetch', 'expr', 'Math', 'return']))
  expect(all.labels).not.toContain('$json')
  expect(all.labels).not.toContain('$index')
  expect((await complete('|', 'each')).labels).toEqual(expect.arrayContaining(['items', '$json', '$index']))
  expect((await complete('|', 'dynamic')).options.find(({ label }) => label === '$json')?.detail).toBe('Each item only')
  expect((await complete('|', 'all', { explicit: false })).found).toEqual([])
})

it('never suggests names that the sandbox lacks', async () => {
  const { labels } = await complete('|', 'each')
  for (const name of [...contract.unavailable, 'import', 'globalThis']) expect(labels).not.toContain(name)
})

it.each<[string, CodeMode]>([
  ['return items[0].|', 'all'],
  ['return items[0].na|', 'all'],
  ['return items[0]?.|', 'all'],
  ['return $json.|', 'each'],
  ['return $json.|', 'dynamic'],
  ['return items.map(item => item.|', 'all'],
  ['return items.map((item, index) => ({ x: item.| }));', 'all'],
  ['return items.filter(function (row) { return row.| });', 'all'],
  ['return items.filter(a => a.name).map(b => b.|)', 'each'],
  ['for (const item of items) { item.| }', 'all'],
  ['const first = items[0];\nreturn [first.|];', 'all'],
  ['const [a] = [1]; const all = items; const one = all.find(i => i.name); one.|', 'all'],
  ['return `${items[0].|}`', 'all'],
  ['const row = items[0].|\nreturn row;', 'all'],
  ['return items[0]\n  .|', 'all'],
])('completes input fields in %s (%s)', async (text, mode) => {
  const { labels } = await complete(text, mode)
  expect(labels).toEqual(expect.arrayContaining(['name', '["a-\\"b"]', 'address', 'tags']))
  expect(labels).not.toContain('map')
})

it('follows nested objects and arrays', async () => {
  expect((await complete('return $json.address.|', 'each')).labels).toContain('city')
  expect((await complete('return $json["address"].|', 'each')).labels).toContain('city')
  expect((await complete('$json.tags.forEach(tag => tag.|)', 'each')).labels).toContain('label')
  expect((await complete('for (const tag of $json.tags) tag.|', 'each')).labels).toContain('label')
})

it('offers members by type', async () => {
  const array = (await complete('items.|')).labels
  expect(array).toEqual(expect.arrayContaining(['map', 'filter', 'length']))
  expect(array).not.toContain('name')
  expect((await complete('$json.name.|', 'each')).labels).toContain('toUpperCase')
  expect((await complete('$json["a-\\"b"].|', 'each')).labels).toContain('toFixed')
  expect((await complete('$json.tags.|', 'each')).labels).toContain('map')
  expect((await complete('Math.|')).labels).toContain('round')
})

it.each<[string, CodeMode]>([
  ['return $json.|', 'all'],
  ['unknown.|', 'each'],
  ['items.map((item, index) => index.|)', 'all'],
  ['const items = load(); items.|', 'all'],
  ['function f($json) { return $json.| }', 'each'],
  ['items.map(item => { const item2 = 1; { const item = f(); item.| } })', 'all'],
  ['let row = items[0]; row.|', 'all'],
  ['const Math = f(); Math.|', 'all'],
  ['const { name } = $json; name.|', 'each'],
  ['return "items[0].|"', 'all'],
  ['// items[0].|', 'all'],
  ['return "it|"', 'all'],
  ['/* it| */', 'all'],
  ['return `it|`', 'all'],
])('stays silent for %s (%s)', async (text, mode) => {
  expect((await complete(text, mode)).options).toEqual([])
})

it('lists locals once and hides shadowed names', async () => {
  const { labels, options } = await complete('const total = 1; const items = 2; |')
  expect(labels).toContain('total')
  expect(options.filter(({ label }) => label === 'items')).toHaveLength(1)
})

it('has no fields without input', async () => {
  expect((await complete('items[0].|', 'all', { sample: [] })).labels).toEqual(contract.members.object)
})

it('completes expression function names', async () => {
  for (const text of ["expr('|", "expr('up|', 1)", 'return expr("|")']) {
    expect((await complete(text)).options).toMatchObject([{ label: 'upper', detail: '(text)' }])
  }
  for (const text of ["other('|')", "expr('upper', '|')", "const expr = f; expr('|')"]) {
    expect((await complete(text)).options).toEqual([])
  }
  const offline = () => Promise.reject(new Error('offline'))
  expect((await complete("expr('|')", 'all', { load: offline })).options).toEqual([])
  expect((await complete('|', 'all', { load: offline })).labels).toContain('items')
})

it.each([['return items[0].|', 'return items[0]["a-\\"b"]'], ['return items[0]?.|', 'return items[0]?.["a-\\"b"]']])(
  'inserts bracket access in %s', async (text, expected) => {
    const { found, options, state } = await complete(text)
    const option = options.find(({ label }) => label.startsWith('['))
    if (typeof option?.apply !== 'function') throw Error('Missing bracket completion')
    const view = new EditorView({ state })
    option.apply(view, option, found[0]?.from ?? 0, state.doc.length)
    expect(view.state.doc.toString()).toBe(expected)
    view.destroy()
  })
