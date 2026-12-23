import { describe, expect, it } from 'vitest'

import { layoutJson } from './jsonLayout'

describe('layoutJson', () => {
  it('indents nested values and keeps empty containers on one line', () => {
    const text = '{"a":[1,{"b":{}}],"c":[],"d":null}'
    expect(layoutJson(text)).toBe(JSON.stringify(JSON.parse(text), null, 2))
    expect(layoutJson(layoutJson(text), 0)).toBe(text)
  })
  it('preserves digits, escapes, duplicate keys and text inside strings', () => {
    const text = '{"n":9007199254740993,"d":1.00,"e":1E+2,"s":"a, {\\"b\\": [\\u00e9]}\\\\","n":-0}'
    const formatted = layoutJson(text)
    for (const part of ['9007199254740993', '1.00', '1E+2', '"a, {\\"b\\": [\\u00e9]}\\\\"', '"n": -0']) {
      expect(formatted).toContain(part)
    }
    expect(layoutJson(formatted, 0)).toBe(text)
  })
  it('leaves scalars and invalid JSON unchanged', () => {
    for (const text of ['null', '"x"', '1.50', '', '{"a": }', '{"a":1']) expect(layoutJson(text)).toBe(text)
  })
})
