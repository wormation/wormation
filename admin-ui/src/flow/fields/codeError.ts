/** The script line that the Code node's JavaScript engine appended to an error. */
export function codeErrorLine(message: string): number | undefined {
  const lines = message.trimEnd().split('\n')
  let first = lines.length - 1
  while (first > 0 && lines[first]?.startsWith('    at ')) first--
  // The innermost frame can be a native function without a script location.
  for (const line of lines.slice(first)) {
    const match = /(?:at line (\d+), col \d+ \(native\)|\(unknown at :(\d+):\d+\))$/.exec(line)
    if (match) return Number(match[1] ?? match[2])
  }
}
