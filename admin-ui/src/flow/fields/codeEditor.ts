import { history } from '@codemirror/commands'
import { bracketMatching, indentOnInput } from '@codemirror/language'
import { EditorState, type Extension } from '@codemirror/state'
import { EditorView, lineNumbers } from '@codemirror/view'

import { codeAppearance } from './codeAppearance'

/** Shared by the SQL and JavaScript editors. */
export function codeEditor(readonly: boolean): Extension[] {
  return [
    codeAppearance, lineNumbers(), bracketMatching(), indentOnInput(), history(), EditorView.lineWrapping,
    EditorState.readOnly.of(readonly), EditorView.editable.of(!readonly),
  ]
}
