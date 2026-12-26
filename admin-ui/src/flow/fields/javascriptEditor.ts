import {
  acceptCompletion, autocompletion, closeBrackets, closeBracketsKeymap, closeCompletion, completionStatus,
  currentCompletions,
} from '@codemirror/autocomplete'
import { defaultKeymap, historyKeymap, indentWithTab, isolateHistory } from '@codemirror/commands'
import { javascript } from '@codemirror/lang-javascript'
import { foldGutter, foldKeymap, syntaxTree } from '@codemirror/language'
import { linter, lintGutter, lintKeymap } from '@codemirror/lint'
import { highlightSelectionMatches, search, searchKeymap } from '@codemirror/search'
import { EditorSelection, EditorState, StateEffect, Transaction } from '@codemirror/state'
import {
  drawSelection, EditorView, highlightActiveLine, highlightActiveLineGutter, keymap, rectangularSelection,
} from '@codemirror/view'

import { DATA_FIELD } from '../dataMapping'
import { codeEditor } from './codeEditor'
import { expressionCatalog } from './expressionCatalog'
import { javascriptCompletion, type CodeContext } from './javascriptCompletion'
import { isStarter, javascriptDiagnostics, type CodeActions } from './javascriptDiagnostics'

/** Keep focus while suggestions update, so a quick Tab does not leave the editor. */
function acceptSuggestion(view: EditorView) {
  return acceptCompletion(view)
    || completionStatus(view.state) === 'pending' || currentCompletions(view.state).length > 0
}

/** The mode or the input changed, but not the document. */
const contextChanged = StateEffect.define()

export function createJavascriptEditor(options: {
  parent: HTMLElement
  doc: string
  inputId: string
  readonly: boolean
  expanded: boolean
  context: () => CodeContext
  actions: CodeActions
  change: (source: string) => void
}) {
  const { readonly, expanded } = options
  return new EditorView({
    parent: options.parent,
    doc: options.doc,
    extensions: [
      ...codeEditor(readonly),
      ...(expanded ? [] : [EditorView.theme({ '.cm-content, .cm-gutter': { minHeight: '8rem' } })]),
      javascript(), foldGutter(), search(), highlightSelectionMatches(),
      drawSelection(), rectangularSelection(), EditorState.allowMultipleSelections.of(true),
      EditorView.contentAttributes.of({
        id: options.inputId, 'aria-label': 'JavaScript', 'aria-describedby': `${options.inputId}-help`,
        'aria-readonly': String(readonly), tabindex: '0',
      }),
      ...(readonly ? [] : [
        highlightActiveLine(), highlightActiveLineGutter(), closeBrackets(), lintGutter(),
        autocompletion({ override: javascriptCompletion(options.context, expressionCatalog) }),
        linter(view => javascriptDiagnostics(view.state, options.context().mode, options.actions), {
          needsRefresh: update => update.transactions.some(t => t.effects.some(e => e.is(contextChanged))),
        }),
        EditorView.domEventHandlers({
          drop(event) {
            // The mapping pane's text fallback contains expression braces, not JavaScript.
            if (!event.dataTransfer?.types.includes(DATA_FIELD)) return false
            event.preventDefault()
            return true
          },
        }),
        EditorView.updateListener.of((update) => {
          if (update.docChanged && !update.transactions.some(t => t.annotation(Transaction.remote))) {
            options.change(update.state.doc.toString())
          }
        }),
      ]),
      keymap.of([
        ...(readonly ? [] : [
          { key: 'Tab', run: acceptSuggestion },
          // Keep Tab navigation in the inspector. The expanded editor can toggle it.
          ...(expanded ? [indentWithTab] : []),
          ...closeBracketsKeymap, ...lintKeymap, ...historyKeymap,
        ]),
        ...searchKeymap, ...foldKeymap, ...defaultKeymap,
      ]),
    ],
  })
}

export function refreshContext(view: EditorView) {
  closeCompletion(view)
  view.dispatch({ effects: contextChanged.of(null) })
}

/** Update the document after a change made outside this editor. */
export function setSource(view: EditorView, source: string) {
  if (view.state.doc.toString() === source) return
  view.dispatch({
    changes: { from: 0, to: view.state.doc.length, insert: source }, annotations: Transaction.remote.of(true),
  })
}

/** Replace the script as one undo step. */
export function replaceScript(view: EditorView, source: string, anchor = 0) {
  view.dispatch({
    changes: { from: 0, to: view.state.doc.length, insert: source }, selection: { anchor }, scrollIntoView: true,
    userEvent: 'input', annotations: isolateHistory.of('full'),
  })
  view.focus()
}

/** Replace an untouched script. Otherwise add the example as a comment. */
export function insertExample(view: EditorView, label: string, code: string) {
  const { state } = view
  let from = 0
  let to = state.doc.length
  let insert = code
  let anchor = code.length
  if (!isStarter(state.doc.toString())) {
    from = state.doc.lineAt(state.selection.main.head).from
    // A new line inside a template or comment would become part of it.
    const node = syntaxTree(state).resolveInner(from, 0)
    let statement = node
    let literal = false
    for (let part = node; part.parent; part = part.parent) {
      literal ||= ['TemplateString', 'BlockComment', 'String'].includes(part.name)
      statement = part
    }
    if (literal) from = state.doc.lineAt(statement.from).from
    to = from
    insert = `// ${label}:\n${code.split('\n').map(line => `// ${line}\n`).join('')}`
    anchor = from + insert.length
  }
  view.dispatch({
    changes: { from, to, insert }, selection: { anchor }, scrollIntoView: true,
    userEvent: 'input', annotations: isolateHistory.of('full'),
  })
  view.focus()
}

export function goToLine(view: EditorView, number: number) {
  if (number > view.state.doc.lines) return
  const { from } = view.state.doc.line(number)
  view.dispatch({
    selection: EditorSelection.cursor(from), effects: EditorView.scrollIntoView(from, { y: 'center' }),
  })
  view.focus()
}
