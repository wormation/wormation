import { HighlightStyle, syntaxHighlighting } from '@codemirror/language'
import { EditorView } from '@codemirror/view'
import { tags } from '@lezer/highlight'

// CSS variables update existing views without replacing the document, selection, or history.
export const codeAppearance = [
  EditorView.theme({
    '&': { color: 'var(--foreground)', backgroundColor: 'var(--background)' },
    '&.cm-focused': { outline: '2px solid var(--ring)', outlineOffset: '-2px' },
    '.cm-content': { caretColor: 'var(--foreground)' },
    '.cm-cursor': { borderLeftColor: 'var(--foreground)' },
    '.cm-tooltip': {
      color: 'var(--popover-foreground)',
      backgroundColor: 'var(--popover)',
      borderColor: 'var(--border)',
    },
    '.cm-tooltip-autocomplete > ul > li[aria-selected]': {
      color: 'var(--accent-foreground)',
      backgroundColor: 'var(--accent)',
    },
    '.cm-gutters': {
      color: 'var(--muted-foreground)', backgroundColor: 'var(--background)', borderRight: '1px solid var(--border)',
    },
    '.cm-activeLine, .cm-activeLineGutter': { backgroundColor: 'color-mix(in oklch, var(--accent) 50%, transparent)' },
    '.cm-activeLineGutter': { color: 'var(--foreground)' },
    '&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground': {
      backgroundColor: 'color-mix(in oklch, var(--ring) 35%, transparent)',
    },
    '.cm-selectionMatch': { backgroundColor: 'color-mix(in oklch, var(--ring) 20%, transparent)' },
    '.cm-foldPlaceholder': { color: 'var(--muted-foreground)', backgroundColor: 'var(--muted)', borderColor: 'var(--border)' },
    '.cm-panels': { color: 'var(--foreground)', backgroundColor: 'var(--card)', borderColor: 'var(--border)' },
    '.cm-panels.cm-panels-bottom': { borderTopColor: 'var(--border)' },
    '.cm-panel.cm-search input, .cm-panel.cm-search button': { fontSize: 'inherit' },
    '.cm-textfield': { backgroundColor: 'var(--background)', borderColor: 'var(--input)' },
    '.cm-button': { backgroundColor: 'var(--muted)', backgroundImage: 'none', borderColor: 'var(--border)' },
    '.cm-searchMatch': { backgroundColor: 'color-mix(in oklch, var(--warning) 30%, transparent)' },
    '.cm-searchMatch-selected': { backgroundColor: 'color-mix(in oklch, var(--warning) 60%, transparent)' },
    '.cm-diagnostic-error': { borderLeftColor: 'var(--destructive)' },
    '.cm-diagnostic-warning': { borderLeftColor: 'var(--warning)' },
    '.cm-diagnosticAction': { color: 'var(--primary-foreground)', backgroundColor: 'var(--primary)' },
    '.cm-panel.cm-panel-lint ul [aria-selected]': { color: 'var(--accent-foreground)', backgroundColor: 'var(--accent)' },
    '.cm-matchingBracket': { outline: '1px solid var(--ring)', backgroundColor: 'var(--accent)' },
  }),
  syntaxHighlighting(HighlightStyle.define([
    { tag: [tags.keyword, tags.bool, tags.null], color: 'var(--json-literal)' },
    { tag: [tags.string, tags.regexp], color: 'var(--json-string)' },
    { tag: [tags.number, tags.atom], color: 'var(--json-number)' },
    { tag: [tags.propertyName, tags.function(tags.variableName)], color: 'var(--json-key)' },
    { tag: tags.comment, color: 'var(--muted-foreground)', fontStyle: 'italic' },
    { tag: tags.invalid, color: 'var(--destructive)' },
  ])),
]

export const expressionAppearance = syntaxHighlighting(HighlightStyle.define([
  { tag: tags.variableName, color: 'var(--json-key)' },
  { tag: tags.function(tags.variableName), fontWeight: '600' },
  { tag: tags.operator, color: 'var(--muted-foreground)' },
  { tag: tags.meta, color: 'var(--json-literal)', fontWeight: '600' },
]))
