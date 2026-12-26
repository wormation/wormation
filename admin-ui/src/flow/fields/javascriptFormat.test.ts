import { expect, it, vi } from 'vitest'
import { formatJavascript } from './javascriptFormat'
import { MAX_SOURCE_BYTES, sourceBytes } from './javascriptSource'

it('formats a function body and preserves trailing comments and template content', async () => {
  const source = 'return items.map(item=>{if(item.id){return {label:`a\n  b`}}return item})// end'
  const formatted = [
    'return items.map((item) => {',
    '  if (item.id) {',
    '    return {',
    '      label: `a',
    '  b`,',
    '    };',
    '  }',
    '  return item;',
    '}); // end',
  ].join('\n')
  expect(await formatJavascript(source, 0)).toMatchObject({ source: formatted })
  expect(await formatJavascript(formatted, 0)).toMatchObject({ source: formatted })
  expect(await formatJavascript('return items;\n', 0)).toMatchObject({ source: 'return items;\n' })
})

it('checks the UTF-8 byte limit before and after formatting', async () => {
  const exact = '//' + 'é'.repeat((MAX_SOURCE_BYTES - 2) / 2)
  expect(sourceBytes(exact)).toBe(MAX_SOURCE_BYTES)
  expect(await formatJavascript(exact, 0)).toMatchObject({ source: exact })
  expect(await formatJavascript(exact + 'a', 0)).toEqual({ error: expect.stringContaining('before formatting') })
  const grows = 'return items\n' + exact.slice(0, -7) + 'x'
  expect(sourceBytes(grows)).toBe(MAX_SOURCE_BYTES)
  expect(await formatJavascript(grows, 0)).toEqual({ error: expect.stringContaining('would exceed') })
})

it('reports a failed lazy import separately from syntax errors', async () => {
  vi.doMock('prettier/standalone', () => { throw Error('Chunk unavailable') })
  try {
    expect(await formatJavascript('return items;', 0)).toEqual({ error: expect.stringContaining('load the formatter') })
  } finally {
    vi.doUnmock('prettier/standalone')
  }
})
