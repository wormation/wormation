import { completeFromList, type CompletionContext, type CompletionResult } from '@codemirror/autocomplete'
import type { DataField } from '../dataMapping'

const common = [
  { label: 'items', detail: 'array of input objects', type: 'variable' },
  { label: 'fetch', detail: '(url) → { status, body }', type: 'function' },
  { label: 'expr', detail: '(name, ...args) → Wormation expression function', type: 'function' },
]
const allItems = completeFromList(common)
const eachItem = completeFromList([...common,
  { label: '$json', detail: 'current item', type: 'variable' },
  { label: '$index', detail: 'zero-based item index', type: 'variable' },
])

export function javascriptCompletion(context: CompletionContext, each: boolean, fields: DataField[]) {
  const member = context.matchBefore(/(?<![\w$.])(?:items\[\d+\]|\$json)\.[\w$]*$/)
  if (!member) return (each ? eachItem : allItems)(context)
  if (!each && member.text.startsWith('$json')) return null
  const dot = member.from + member.text.indexOf('.')
  // Paths are relative to the typed object. Replace the dot for bracket access.
  return {
    from: dot + 1,
    options: fields.map(({ path, type }) => ({
      label: path.startsWith('.') ? path.slice(1) : path,
      detail: type,
      type: 'property',
      apply(view, _completion, from, to) {
        const start = from - 1
        view.dispatch({ changes: { from: start, to, insert: path },
          selection: { anchor: start + path.length }, userEvent: 'input.complete' })
      },
    })),
  } satisfies CompletionResult
}
