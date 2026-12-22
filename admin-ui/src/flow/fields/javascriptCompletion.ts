import { completeFromList, snippetCompletion, type Completion, type CompletionContext, type CompletionResult, type CompletionSource } from '@codemirror/autocomplete'
import { localCompletionSource, snippets } from '@codemirror/lang-javascript'
import { syntaxTree } from '@codemirror/language'

import type { ExpressionFunction } from '@/gen/wormation/v1/flow_pb'
import type { DataField } from '../dataMapping'
import contract from './codeContract.json'
import { declaration, resolveShape, shapeType, type CodeMode, type SyntaxNode } from './codeScope'

export type CodeContext = { mode: CodeMode; fields: readonly DataField[] }

const statics = new Map<string, string[]>(Object.entries(contract.globals))
const members = new Map<string, string[]>(Object.entries(contract.members))
const properties = new Set(['length', 'PI', 'MAX_SAFE_INTEGER', 'MIN_SAFE_INTEGER'])
const quiet = new Set(['String', 'TemplateString', 'RegExp', 'LineComment', 'BlockComment', 'VariableDefinition', 'PropertyDefinition', 'Number', 'Label'])

const member = (label: string): Completion => ({ label, type: properties.has(label) ? 'property' : 'method' })
const language: Completion[] = [
  // A function body cannot contain modules.
  ...snippets.filter(({ label }) => !['import', 'class'].includes(label)),
  snippetCompletion('return ${}', { label: 'return', type: 'keyword' }),
  ...['const', 'let', 'if', 'else', 'for', 'of', 'while', 'break', 'continue', 'throw', 'try', 'catch', 'new', 'typeof', 'true', 'false', 'null', 'undefined']
    .map(label => ({ label, type: 'keyword' })),
  ...[...statics].map(([label]) => ({ label, type: /^[A-Z]/.test(label) ? 'class' : 'function' })),
].map(option => ({ ...option, boost: -20 }))
const completeLanguage = completeFromList(language)

function injected(mode: CodeMode): Completion[] {
  const only = mode === 'dynamic' ? 'Each item only' : undefined
  return [
    { label: 'items', detail: 'all input items', type: 'variable' },
    ...(mode === 'all' ? [] : [
      { label: '$json', detail: only ?? 'current item', type: 'variable' },
      { label: '$index', detail: only ?? 'position, from 0', type: 'variable' },
    ]),
    { label: 'fetch', detail: '(url) → { status, body }', type: 'function' },
    { label: 'expr', detail: '(name, ...args)', type: 'function' },
  ].map(option => ({ ...option, boost: 50 }))
}

/** The nearest member access whose property is being typed. */
function memberAccess(node: SyntaxNode) {
  const access = node.name === 'MemberExpression' ? node : node.parent
  if (access?.name !== 'MemberExpression') return
  const property = access.getChild('PropertyName')
  const dot = access.getChild('.') ?? access.getChild('?.')
  return dot && access.firstChild ? { receiver: access.firstChild, dot, from: property?.from ?? dot.to } : undefined
}

export function memberCompletion(context: CompletionContext, { mode, fields }: CodeContext): CompletionResult | null {
  const node = syntaxTree(context.state).resolveInner(context.pos, -1)
  if (!['.', '?.', 'PropertyName'].includes(node.name)) return null
  const access = memberAccess(node)
  if (!access || access.dot.to > context.pos) return null
  const { receiver, dot, from } = access
  const read = (part: { from: number; to: number }) => context.state.sliceDoc(part.from, part.to)
  // Right after the dot, the parser takes the next word as its property.
  const start = from > context.pos ? dot.to : from
  const known = receiver.name === 'VariableName' && !declaration(receiver, read(receiver), read)
    ? statics.get(read(receiver)) : undefined
  if (known) return { from: start, options: known.map(member), validFor: /^[\w$]*$/ }

  const shape = resolveShape(receiver, mode, fields, read)
  if (!shape) return null
  const type = shapeType(shape, fields)
  const children = shape.kind === 'item' && type === 'object' ? fields.filter(({ path }) => {
    if (!path.startsWith(shape.path)) return false
    const rest = path.slice(shape.path.length)
    return /^(?:\.\w+|\["(?:[^"\\]|\\.)*"\])$/.test(rest)
  }) : []
  return {
    from: start,
    options: [
      ...children.map(({ path, type }): Completion => {
        const segment = path.slice(shape.kind === 'item' ? shape.path.length : 0)
        if (segment.startsWith('.')) return { label: segment.slice(1), detail: type, type: 'property', boost: 40 }
        return {
          label: segment, detail: type, type: 'property', boost: 40,
          apply(view, _completion, applyFrom, to) {
            // Bracket access replaces the dot but keeps optional chaining.
            const begin = dot.name === '.' ? dot.from : applyFrom
            view.dispatch({
              changes: { from: begin, to, insert: segment },
              selection: { anchor: begin + segment.length }, userEvent: 'input.complete',
            })
          },
        }
      }),
      ...(members.get(type ?? '') ?? []).map(member),
    ],
  }
}

function namesCompletion(context: CompletionContext, { mode }: CodeContext): CompletionResult | null {
  const node = syntaxTree(context.state).resolveInner(context.pos, -1)
  if (quiet.has(node.name) || memberAccess(node)?.dot.to === context.pos || node.name === 'PropertyName') return null
  const word = context.matchBefore(/[\w$]*$/)
  if (!word || (!word.text && !context.explicit)) return null
  const read = (part: { from: number; to: number }) => context.state.sliceDoc(part.from, part.to)
  const result = completeLanguage(context)
  const names = injected(mode).filter(({ label }) => !declaration(node, label, read))
  const local = localCompletionSource(context)
  return {
    from: word.from,
    options: [
      ...names,
      ...(local?.options ?? []).map(option => ({ ...option, boost: 20 })),
      ...(result && 'options' in result ? result.options : []),
    ],
    validFor: /^[\w$]*$/,
  }
}

async function functionCompletion(
  context: CompletionContext, load: () => Promise<{ functions: ExpressionFunction[] }>,
): Promise<CompletionResult | null> {
  const node = syntaxTree(context.state).resolveInner(context.pos, -1)
  const args = node.name === 'String' ? node.parent : undefined
  const callee = args?.name === 'ArgList' ? args.parent?.firstChild : undefined
  const read = (part: { from: number; to: number }) => context.state.sliceDoc(part.from, part.to)
  if (!callee || callee.name !== 'VariableName' || read(callee) !== 'expr' || declaration(callee, 'expr', read)
    || args?.firstChild?.nextSibling?.from !== node.from || !/^['"][\w$]*$/.test(context.state.sliceDoc(node.from, context.pos))) return null
  try {
    const { functions } = await load()
    return {
      from: node.from + 1,
      options: functions.map(({ name, signature, description }) => ({
        label: name, detail: signature.startsWith(name) ? signature.slice(name.length) : signature, info: description, type: 'function',
      })),
      validFor: /^[\w$]*$/,
    }
  } catch {
    return null
  }
}

export function javascriptCompletion(
  current: () => CodeContext, load: () => Promise<{ functions: ExpressionFunction[] }>,
): CompletionSource[] {
  return [
    context => memberCompletion(context, current()),
    context => namesCompletion(context, current()),
    context => functionCompletion(context, load),
  ]
}
