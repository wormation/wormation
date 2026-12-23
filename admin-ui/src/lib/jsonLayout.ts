const TOKENS = /"(?:[^"\\]|\\.)*"|[{}[\],:]|[^\s{}[\],:"]+/g

/**
 * Changes only the whitespace between JSON tokens. Unlike a parse and stringify
 * round trip this keeps every digit, escape and duplicate key as written.
 * Text that is not valid JSON is returned unchanged.
 */
export function layoutJson(text: string, indent = 2): string {
  try {
    JSON.parse(text)
  } catch {
    return text
  }
  let output = ''
  let depth = 0
  let opened = false
  const line = () => indent ? `\n${' '.repeat(indent * depth)}` : ''
  for (const [token] of text.matchAll(TOKENS)) {
    if (token === '}' || token === ']') {
      depth--
      output += opened ? token : line() + token
      opened = false
      continue
    }
    if (opened) output += line()
    opened = token === '{' || token === '['
    if (opened) depth++
    if (token === ',') output += token + line()
    else if (token === ':') output += indent ? ': ' : ':'
    else output += token
  }
  return output
}
