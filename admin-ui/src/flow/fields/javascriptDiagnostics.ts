import type { Action, Diagnostic } from '@codemirror/lint'
import { ensureSyntaxTree, syntaxTree } from '@codemirror/language'
import type { EditorState } from '@codemirror/state'

import contract from './codeContract.json'
import { declaration, insideFunction, unwrap, type CodeMode, type SyntaxNode } from './codeScope'

export const MAX_SOURCE_BYTES = 64 * 1024
export type CodeActions = { switchMode: (mode: 'all' | 'each') => void; useStarter: () => void }

const unavailable = new Set(contract.unavailable)
const starters = new Set(contract.examples.filter(({ label }) => label === 'Pass through').map(({ code }) => code))
const encoder = new TextEncoder()

export const sourceBytes = (source: string) => encoder.encode(source).length
export const isStarter = (source: string) => !source.trim() || starters.has(source.trim())

/** Advice only. The script never runs here and saving stays possible. */
export function javascriptDiagnostics(state: EditorState, mode: CodeMode, actions: CodeActions): Diagnostic[] {
  const found: Diagnostic[] = []
  const read = (node: { from: number; to: number }) => state.sliceDoc(node.from, node.to)
  const other = mode === 'all' ? 'each' : 'all'
  const switchMode: Action = {
    name: `Switch to ${other === 'each' ? 'Each item' : 'All items'}`, apply: () => { actions.switchMode(other) },
  }
  const starter: Action = { name: 'Use matching example', apply: () => { actions.useStarter() } }
  const untouched = isStarter(state.doc.toString())
  const errorLines = new Set<number>()
  let reported: SyntaxNode | undefined

  const tree = ensureSyntaxTree(state, state.doc.length, 200) ?? syntaxTree(state)
  tree.iterate({
    enter(ref) {
      if (ref.type.isError) {
        const line = state.doc.lineAt(ref.from)
        if (errorLines.has(line.number)) return
        errorLines.add(line.number)
        const text = read(ref).trim()
        const to = Math.min(ref.to > ref.from ? ref.to : ref.from + 1, state.doc.length)
        found.push({
          from: ref.to > ref.from ? ref.from : Math.max(0, Math.min(ref.from, to - 1)), to, severity: 'error',
          message: text ? `Unexpected ${text.length > 30 ? 'code' : `“${text}”`}` : 'Something is missing here',
        })
        return
      }
      if (ref.name === 'AwaitExpression') {
        found.push({
          from: ref.from, to: ref.from + 5, severity: 'warning',
          message: 'The script runs synchronously. Remove await: fetch returns its result directly.',
        })
        return
      }
      if (ref.name === 'ReturnStatement' && mode !== 'dynamic' && !insideFunction(ref.node)) {
        const value = unwrap(ref.node.firstChild?.nextSibling)
        if (!value) return
        const name = value.name === 'VariableName' && !declaration(value, read(value), read) ? read(value) : undefined
        const wrong = mode === 'all'
          ? value.name === 'ObjectExpression' || name === '$json'
          : value.name === 'ArrayExpression' || name === 'items'
        if (!wrong) return
        reported = value
        found.push({
          from: value.from, to: value.to, severity: 'warning',
          message: mode === 'all' ? 'All items must return an array of objects.' : 'Each item must return one object.',
          actions: [...(untouched ? [starter] : []), switchMode],
        })
        return
      }
      if (ref.name !== 'VariableName') return
      const name = read(ref)
      const injected = mode === 'all' && (name === '$json' || name === '$index')
      if (!injected && !unavailable.has(name)) return
      const node = ref.node
      if (reported?.from === node.from && reported.to === node.to) return
      if (node.parent?.name === 'UnaryExpression' && node.parent.firstChild?.name === 'typeof') return
      if (declaration(node, name, read)) return
      found.push({
        from: ref.from, to: ref.to, severity: 'warning',
        message: injected ? `${name} is only set in Each item.` : `${name} is not available in the Code node.`,
        ...(injected ? { actions: [switchMode] } : {}),
      })
    },
  })
  if (sourceBytes(state.doc.toString()) > MAX_SOURCE_BYTES) {
    found.push({ from: 0, to: state.doc.line(1).to, severity: 'error', message: 'The script is larger than 64 KiB and cannot run.' })
  }
  return found
}
