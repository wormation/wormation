import { javascript } from '@codemirror/lang-javascript'
import { EditorState } from '@codemirror/state'
import { expect, it, vi } from 'vitest'

import contract from './codeContract.json'
import { codeErrorLine } from './codeError'
import type { CodeMode } from './codeScope'
import { javascriptDiagnostics } from './javascriptDiagnostics'

const actions = { switchMode: vi.fn(), useStarter: vi.fn() }
const check = (doc: string, mode: CodeMode = 'all') =>
  javascriptDiagnostics(EditorState.create({ doc, extensions: javascript() }), mode, actions)
const messages = (doc: string, mode?: CodeMode) => check(doc, mode).map(({ message }) => message)

it('accepts every example in its mode', () => {
  for (const { mode, code } of contract.examples) {
    if (mode !== 'all' && mode !== 'each' && mode !== 'dynamic') throw Error(mode)
    expect(messages(code, mode)).toEqual([])
  }
})

it.each<[string, CodeMode, string]>([
  ['return (;', 'all', 'missing'],
  ['return items; )', 'all', 'Unexpected “)”'],
  ['return items.map(', 'all', 'missing'],
  ['return [$json];', 'all', '$json is only set'],
  ['return [{ i: $index }];', 'all', '$index is only set'],
  ['return { a: 1 };', 'all', 'array of objects'],
  ['return ({ a: 1 });', 'all', 'array of objects'],
  ['if (items.length) return $json;', 'all', 'array of objects'],
  ['return [$json];', 'each', 'one object'],
  ['return items;', 'each', 'one object'],
  ['const r = await fetch("x"); return [];', 'all', 'synchronously'],
  ['console.log(1); return [];', 'all', 'console is not available'],
])('reports %s once (%s)', (doc, mode, message) => {
  const found = messages(doc, mode)
  expect(found).toHaveLength(1)
  expect(found[0]).toContain(message)
})

it.each<[string, CodeMode]>([
  ['return items.map(item => { return { a: 1 }; });', 'all'],
  ['function row() { return { a: 1 }; }\nreturn [row()];', 'all'],
  ['const $json = items[0];\nreturn [$json];', 'all'],
  ['return items.map(($json, $index) => ({ ...$json, $index }));', 'all'],
  ['const console = { log() {} }; console.log(1); return items;', 'all'],
  ['return typeof console === "undefined" ? items : [];', 'all'],
  ['return [{ console: 1 }, { a: items.console }];', 'all'],
  ['return build();', 'each'],
  ['return { rows: items.map(i => [i]) };', 'each'],
  ['return { a: 1 };', 'dynamic'],
  ['return [$json, $index];', 'dynamic'],
  ['', 'all'],
])('accepts %s (%s)', (doc, mode) => {
  expect(messages(doc, mode)).toEqual([])
})

it('offers fixes without changing edited scripts', () => {
  const [starter] = check('return items;', 'each')
  expect(starter?.actions?.map(({ name }) => name)).toEqual(['Use matching example', 'Switch to All items'])
  const [edited] = check('return { a: 1 };')
  expect(edited?.actions?.map(({ name }) => name)).toEqual(['Switch to Each item'])
})

it('checks the size in UTF-8 bytes', () => {
  expect(messages(`return items; // ${'x'.repeat(65_500)}`)).toEqual([])
  expect(messages(`return items; // ${'ü'.repeat(33_000)}`)).toEqual([expect.stringContaining('64 KiB')])
})

it.each([
  ["SyntaxError: unexpected token ';', primary expression at line 2, col 9 (native)", 2],
  ['Error: x (unknown at :3:7)\n    at f (unknown at :3:7)\n    at <main> (unknown at :9:1)', 3],
  ['node `code` failed: Error: at line 7, col 1 (unknown at :1:7)\n    at <main> (unknown at :1:7)', 1],
  ['Error: denied\n    at fetch (native at src/lib.rs:180:5)\n    at <main> (unknown at :4:2)', 4],
  ['All items: return an array of objects, for example return items;', undefined],
  ['"thrown text"', undefined],
])('finds the script line in %s', (message, line) => {
  expect(codeErrorLine(message)).toBe(line)
})
