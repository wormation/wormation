import type { syntaxTree } from '@codemirror/language'

import { fieldSegment, type DataField } from '../dataMapping'

export type SyntaxNode = ReturnType<ReturnType<typeof syntaxTree>['resolveInner']>
export type CodeMode = 'all' | 'each' | 'dynamic'
type Read = (node: { from: number; to: number }) => string

/** What an expression refers to, as far as the loaded input shows. */
export type Shape = { kind: 'items' } | { kind: 'item'; path: string }

const functions = new Set(['ArrowFunction', 'FunctionExpression', 'FunctionDeclaration', 'MethodDeclaration'])
const scopes = new Set([...functions, 'Script', 'Block', 'ForStatement', 'CatchClause', 'ClassBody', 'SwitchBody'])
const itemCallbacks = new Set(['map', 'filter', 'find', 'some', 'every', 'forEach', 'flatMap'])
const sameArray = new Set(['filter', 'slice', 'reverse', 'sort'])
const oneElement = new Set(['at', 'find', 'pop', 'shift'])

export function insideFunction(node: SyntaxNode) {
  for (let parent = node.parent; parent; parent = parent.parent) if (functions.has(parent.name)) return true
  return false
}

export function unwrap(node: SyntaxNode | null | undefined): SyntaxNode | undefined {
  while (node?.name === 'ParenthesizedExpression') node = node.firstChild?.nextSibling
  return node ?? undefined
}

/** The declaration that a name used at this node refers to. Undefined for globals. */
export function declaration(node: SyntaxNode, name: string, read: Read): SyntaxNode | undefined {
  function search(parent: SyntaxNode): SyntaxNode | undefined {
    for (let child = parent.firstChild; child; child = child.nextSibling) {
      if (child.name === 'VariableDefinition') {
        if (read(child) === name) return child
      } else if (child.name === 'FunctionDeclaration' || child.name === 'ClassDeclaration') {
        const own = child.getChild('VariableDefinition')
        if (own && read(own) === name) return own
      } else if (!scopes.has(child.name)) {
        const found = search(child)
        if (found) return found
      }
    }
  }
  for (let scope: SyntaxNode | null = node; scope; scope = scope.parent) {
    const found = scopes.has(scope.name) ? search(scope) : undefined
    if (found) return found
  }
}

export function resolveShape(
  start: SyntaxNode | null | undefined, mode: CodeMode, fields: readonly DataField[], read: Read, depth = 0,
): Shape | undefined {
  const node = unwrap(start)
  if (!node || depth > 20) return
  const resolve = (next: SyntaxNode | null | undefined) => resolveShape(next, mode, fields, read, depth + 1)
  const element = (array: Shape | undefined): Shape | undefined => {
    if (array?.kind === 'items') return { kind: 'item', path: '' }
    return array && shapeType(array, fields) === 'array' ? { kind: 'item', path: `${array.path}[0]` } : undefined
  }

  if (node.name === 'VariableName') {
    const name = read(node)
    const defined = declaration(node, name, read)
    if (!defined) {
      if (name === 'items') return { kind: 'items' }
      return name === '$json' && mode !== 'all' ? { kind: 'item', path: '' } : undefined
    }
    const owner = defined.parent
    if (owner?.name === 'ForOfSpec') return element(resolve(owner.lastChild?.name === ')' ? owner.lastChild.prevSibling : owner.lastChild))
    if (owner?.name === 'VariableDeclaration') {
      const equals = defined.nextSibling
      return owner.firstChild?.name === 'const' && equals?.name === 'Equals' ? resolve(equals.nextSibling) : undefined
    }
    // Only the first parameter of an array callback receives the element.
    const callback = owner?.name === 'ParamList' ? owner.parent : undefined
    const args = callback?.parent
    const first = owner?.firstChild?.name === '(' ? owner.firstChild.nextSibling : owner?.firstChild
    if (!callback || args?.name !== 'ArgList' || first?.from !== defined.from
      || args.firstChild?.nextSibling?.from !== callback.from) return
    const callee = args.parent?.firstChild
    const method = callee?.name === 'MemberExpression' ? callee.getChild('PropertyName') : undefined
    return method && itemCallbacks.has(read(method)) ? element(resolve(callee?.firstChild)) : undefined
  }

  if (node.name === 'CallExpression') {
    const callee = node.firstChild
    const method = callee?.name === 'MemberExpression' ? callee.getChild('PropertyName') : undefined
    if (!method) return
    const receiver = resolve(callee?.firstChild)
    if (!receiver || shapeType(receiver, fields) !== 'array') return
    if (sameArray.has(read(method))) return receiver
    return oneElement.has(read(method)) ? element(receiver) : undefined
  }

  if (node.name === 'MemberExpression') {
    const receiver = resolve(node.firstChild)
    const key = node.lastChild?.name === ']' ? node.lastChild.prevSibling : node.lastChild
    if (!receiver || !key) return
    if (key.name === 'Number') return element(receiver)
    if (receiver.kind === 'items') return
    let name: string | undefined
    if (key.name === 'PropertyName') name = read(key)
    else if (key.name === 'String') {
      try {
        const parsed: unknown = JSON.parse(read(key).replace(/^'((?:[^'"\\])*)'$/, '"$1"'))
        if (typeof parsed === 'string') name = parsed
      } catch { return }
    }
    if (name === undefined) return
    const path = receiver.path + fieldSegment(name)
    return fields.some(field => field.path === path) ? { kind: 'item', path } : undefined
  }
}

export function shapeType(shape: Shape, fields: readonly DataField[]) {
  if (shape.kind === 'items') return 'array'
  return shape.path ? fields.find(({ path }) => path === shape.path)?.type : 'object'
}
