import { create } from '@bufbuild/protobuf'
import { acceptCompletion, autocompletion, CompletionContext, startCompletion } from '@codemirror/autocomplete'
import { EditorState } from '@codemirror/state'
import { EditorView } from '@codemirror/view'
import { describe, expect, it, vi } from 'vitest'

import { DateFormatSchema, ExpressionFunctionSchema } from '@/gen/wormation/v1/flow_pb'
import { activeCall, dateFormatRange, expressionCompletion, firstArgument } from './expressionLanguage'

const functions = [
  create(ExpressionFunctionSchema, {
    name: 'toJson', signature: 'toJson(value)', methodSignature: 'toJson()', group: 'Types',
  }),
  create(ExpressionFunctionSchema, {
    name: 'join', signature: 'join(array, separator?)', methodSignature: 'join(separator?)', group: 'Arrays',
  }),
  create(ExpressionFunctionSchema, { name: 'now', signature: 'now()', group: 'Dates' }),
]

describe('Date format completion', () => {
  const dates = ['formatDate', 'parseDate'].map(name => create(ExpressionFunctionSchema, {
    name, parameters: [{ label: 'date' }, { label: 'format' }, { label: 'timezone' }],
  }))
  const formats = ['%Y', '%m', '%M', '%.6f', '%:z', '%#z', '%%', '%Y-%m-%d', '%H:%M:%S'].map(code => create(DateFormatSchema, {
    code, meaning: 'Example', example: '03', parseOnly: code === '%#z', formatOnly: code === '%H:%M:%S', pattern: code.length > 4,
  }))
  function complete(doc: string, explicit = false, raw = false) {
    const state = EditorState.create({ doc: doc.replace('|', '') })
    const context = new CompletionContext(state, doc.indexOf('|'), explicit)
    return expressionCompletion(context, dates, [], [], raw, false, formats)
  }
  it('replaces only the current code, preserving nested expressions and quotes', () => {
    const doc = `{{ formatDate(parseDate($json.date, "%F"), 'report-%Y-%|m', 'UTC') }}`
    const result = complete(doc)
    expect(result?.options.map(o => o.label)).toEqual(['%Y', '%m', '%M', '%.6f', '%:z', '%%'])
    expect(result?.from).toBe(doc.indexOf('%|'))
    expect(result?.to).toBe(doc.indexOf('%|') + 2)
    expect(complete(`$now.formatDate("%M|")`, true, true)?.options.map(o => o.label)).toEqual(['%M'])
    expect(complete(`{{ $json.date.parseDate("%#|") }}`)?.options.map(o => o.label)).toEqual(['%#z'])
    expect(complete(`{{ formatDate($now, "%m|") }}`)?.options.map(o => o.label)).toEqual(['%m'])
    expect(complete(`{{ $now.formatDate("%%%.|") }}`)?.options.map(o => o.label)).toEqual(['%.6f'])
  })
  it('repairs unknown and padded directives without swallowing a separator or the rest of the template', () => {
    for (const [pattern, expected] of [['%|Q-%d', '%Q'], ['%|_m/%d', '%_m'], ['%|-%d', '%']] as const) {
      const doc = `{{ formatDate($now, "${pattern}", "UTC") }}`
      const result = complete(doc, true)
      expect(doc.replace('|', '').slice(result?.from, result?.to)).toBe(expected)
    }
    const incomplete = `{{ $now.formatDate('abc%Y) }} after`
    const end = incomplete.indexOf('Y') + 1
    const range = dateFormatRange(incomplete, end, false, dates, formats)
    expect(incomplete.slice(range?.start, range?.end)).toBe('abc%Y')
  })
  it('keeps literal percents, ordinary strings and computed patterns intact', () => {
    expect(complete(`{{ $now.formatDate("%%|") }}`)).toBeNull()
    expect(complete(`{{ upper("%|") }}`, true)).toBeNull()
    expect(complete(`{{ $now.formatDate("%F", "%|") }}`, true)).toBeNull()
    expect(complete(`{{ formatDate($now, $json.pattern|) }}`, true)?.options.some(o => o.label.startsWith('%'))).toBeFalsy()
    expect(complete(`{{ formatDate($now, |) }}`, true)?.options[0]?.apply).toBe('"%Y-%m-%d"')
    expect(complete(`{{ parseDate($json.date, |) }}`, true)?.options.map(o => o.label)).toEqual(['%Y-%m-%d'])
    expect(complete(`{{ formatDate($now, |) }}`, true)?.options.map(o => o.label)).toEqual(['%Y-%m-%d', '%H:%M:%S'])
    const text = `{{ $now.formatDate('abc%Y', 'UTC') }}`
    const range = dateFormatRange(text, text.indexOf('Y'), false, dates, formats)
    expect(text.slice(range?.start, range?.end)).toBe('abc%Y')
  })
})

describe('Expression function completion', () => {
  it('replaces the full regional language tag when completing a slug', () => {
    const slug = create(ExpressionFunctionSchema, {
      name: 'slug', methodSignature: 'slug(language?)',
      parameters: [{ label: 'text' }, { label: 'language?', choices: ['de', 'de-AT', 'de-CH'] }],
    })
    for (const doc of ['{{ slug($json.title, "de|-CH") }}', "{{ $json.title.slug('DE-a|t') }}"]) {
      const state = EditorState.create({ doc: doc.replace('|', '') })
      const result = expressionCompletion(new CompletionContext(state, doc.indexOf('|'), true), [slug], [], [])
      expect(result?.options.find(o => o.label === 'de-AT')?.apply).toBe('"de-AT"')
      expect(state.sliceDoc(result?.from, result?.to)).toMatch(/^["']de-(at|ch)["']$/iu)
    }
  })

  it('offers date methods on clocks and timestamp fields with or without a sample', () => {
    const names = ['toDateString', 'toTimeString', 'toDateTimeString']
    const dates = names.map(name => create(ExpressionFunctionSchema, {
      name, group: 'Dates', signature: `${name}(date, timezone?)`, methodSignature: `${name}(timezone?)`,
      parameters: [{ label: 'date' }, { label: 'timezone?' }],
    }))
    function methods(receiver: string, type?: string) {
      const state = EditorState.create({ doc: `{{ ${receiver}.` })
      const fields = type ? [{ path: '$json.created_at', label: 'created_at', depth: 1, type }] : []
      return expressionCompletion(new CompletionContext(state, state.doc.length, true), dates, fields, [])?.options.map(o => o.label)
    }
    expect(methods('$now')).toEqual(names)
    expect(methods('$now.sub(1, "day")')).toEqual(names)
    expect(methods('$json.created_at')).toEqual(names)
    expect(methods('$json.created_at', 'string')).toEqual(names)
    expect(methods('$json.created_at', 'number')).toEqual([])
    expect(activeCall('$json.created_at.toTimeString(', dates)?.parameter?.label).toBe('timezone?')
    expect(activeCall('toDateString($now, ', dates)?.parameter?.label).toBe('timezone?')
  })
  it('offers the current transform value without inventing a collection index', () => {
    const state = EditorState.create({ doc: '{{ $' })
    const context = new CompletionContext(state, state.doc.length, true)
    const names = (transform: boolean) => expressionCompletion(context, functions, [], [], false, transform)?.options.map(o => o.label)
    expect(names(false)).not.toContain('$value')
    expect(names(true)).toContain('$value')
    expect(names(true)).not.toContain('$index')
  })
  it('selects the complete first argument of inserted examples', () => {
    const example = 'chunk(["a,b", 2], 2)'
    const { start, end } = firstArgument(example)
    expect(example.slice(start, end)).toBe('["a,b", 2]')
  })
  it('tracks the active parameter across nested method calls, arrays and quoted commas', () => {
    const add = create(ExpressionFunctionSchema, {
      name: 'add', methodSignature: 'add(amount, unit, timezone?)', group: 'Dates',
      parameters: [{ label: 'date' }, { label: 'amount' }, { label: 'unit', choices: ['minutes', 'days'] }],
    })
    const hint = activeCall('$now.startOf("day").add(length(["a,b", 2]), "min', [add])
    expect(hint?.parameter?.label).toBe('unit')
    expect(hint?.argument).toBe('"min')
    expect(hint?.signature).toBe(add.methodSignature)
  })
  it.each([
    ['{{ toJ| }}', '{{ toJson(|) }}'],
    ['{{ upper(toJ|) }}', '{{ upper(toJson(|)) }}'],
    ['{{ toJ|($json) }}', '{{ toJson(|$json) }}'],
    ['{{ toJ|son|($json) }}', '{{ toJson(|$json) }}'],
    ['{{ $json.toJ| }}', '{{ $json.toJson()| }}'],
    ['{{ $input.jo| }}', '{{ $input.join(|) }}'],
    ['{{ no| }}', '{{ now()| }}'],
  ])('completes %s as %s (| marks the cursor or selection)', async (before, after) => {
    const anchor = before.indexOf('|')
    const end = before.indexOf('|', anchor + 1)
    const view = new EditorView({
      doc: before.replaceAll('|', ''),
      selection: { anchor, head: end === -1 ? anchor : end - 1 },
      extensions: autocompletion({
        override: [(context) => expressionCompletion(context, functions, [], [])],
        interactionDelay: 0,
      }),
    })
    try {
      expect(startCompletion(view)).toBe(true)
      await vi.waitFor(() => expect(acceptCompletion(view)).toBe(true))
      expect(view.state.doc.toString()).toBe(after.replace('|', ''))
      expect(view.state.selection.main.anchor).toBe(after.indexOf('|'))
    } finally {
      view.destroy()
    }
  })
})
