import { enableAutoUnmount, mount } from '@vue/test-utils'
import { afterEach, expect, test } from 'vitest'
import { ref } from 'vue'
import { expressionInputPage } from '../dataMapping'
import ScreenTextRules from './ScreenTextRules.vue'
import { listError, literalPattern, literalText, pathError, readRules, ruleErrors, type ScreenRule } from './screenText'
import smoke from '../../../../examples/node-smoke-tests/33-screen-text.json'

enableAutoUnmount(afterEach)
const ticket: ScreenRule = { id: 'ticket', field: 'text', action: 'redact', pattern: 'case-[0-9]+' }
const global = {
  stubs: { SimpleSelect: true },
  provide: {
    [expressionInputPage]: ref({ items: [{ messages: [{ content: 'private' }], 'a.b': 'secret', num: 23 }] }),
  },
}

test('literal patterns round-trip Rust metacharacters, leaving regex syntax alone', () => {
  const text = 'a.b\\c+[x](y){2}^$|?*'
  expect(literalPattern(text)).toBe('a\\.b\\\\c\\+\\[x\\]\\(y\\)\\{2\\}\\^\\$\\|\\?\\*')
  expect(literalText(literalPattern(text))).toBe(text)
  expect(literalText('a\\.b')).toBe('a.b')
  for (const pattern of ['a.b', '\\d+', '[abc]', '(?i)test', 'a|b', '\\b', 'a{2}']) {
    expect(literalText(pattern)).toBeUndefined()
  }
})

test('reports list and row boundaries using UTF-8 bytes and the correct rule ID', () => {
  expect(listError([], 0)).toBeTruthy()
  expect(listError([], 16)).toBeUndefined()
  expect(listError([], 17)).toBeTruthy()
  expect(readRules(Array(17).fill(ticket)).error).toContain('maximum is 16')
  expect(listError('é'.repeat(16385), 1)).toContain('32 KiB')
  for (const path of ['one..two', 'one. two', '.one', 'é'.repeat(65), '{{ $json.text }}']) expect(pathError(path)).toBeTruthy()
  expect(pathError('messages.0.content')).toBeUndefined()
  expect(ruleErrors(ticket, [ticket, ticket], 1).id).toBeTruthy()
  expect(ruleErrors({ ...ticket, pattern: literalPattern('.'.repeat(257)) }, [], 0).match).toBeTruthy()
  expect(ruleErrors({ ...ticket, pattern: 'é'.repeat(256) }, [], 0).match).toBeUndefined()
  for (const maxChars of [null, 0, 0.1, 16385]) {
    expect(ruleErrors({ id: 'n', field: 'text', action: 'maxLength', maxChars }, [], 0).match).toBeTruthy()
  }
  const failure = 'node `screen`: rule ticket: a redaction cannot match empty text'
  expect(ruleErrors(ticket, [], 0, failure).server).toContain('empty text')
  expect(ruleErrors({ ...ticket, id: 'other' }, [], 1, failure).server).toBeUndefined()
})

test('opens the smoke flow and JSON strings without writing, and suggests only representable field paths', async () => {
  const rules = smoke.flows[0].definition.nodes.find(node => node.type === 'core.screenText')?.config.rules
  expect(rules).toHaveLength(2)
  const view = mount(ScreenTextRules, { props: { modelValue: rules }, global })
  expect(view.findAll('fieldset')).toHaveLength(2)
  expect(view.findAll('option').map(o => o.attributes('value'))).toEqual(['messages.0.content'])
  expect(view.html()).not.toContain('private')
  const raw = JSON.stringify([{ ...ticket, pattern: 'case-\\d+' }], null, 3)
  await view.setProps({ modelValue: raw })
  expect(view.get('textarea').element.value).toBe('case-\\d+')
  await view.get('button.underline').trigger('click')
  expect(view.get('textarea').element.value).toBe(raw)
  expect(view.emitted('update:modelValue')).toBeUndefined()
})

test('retains broken and unsupported JSON for explicit repair, including edits that are still invalid', async () => {
  const raw = JSON.stringify([{ ...ticket, future: 'keep' }])
  const view = mount(ScreenTextRules, { props: { modelValue: raw }, global })
  expect(view.get('textarea').element.value).toBe(raw)
  expect(view.get('button.underline').attributes('disabled')).toBeDefined()
  expect(view.find('fieldset').exists()).toBe(false)
  await view.get('textarea').setValue('[{')
  expect(view.emitted('update:modelValue')?.at(-1)).toEqual(['[{'])
  expect(readRules('[{').error).toContain('valid JSON')
  expect(readRules('[{"id":"a","id":"b","field":"x","action":"block","pattern":"x"}]').error).toContain('duplicate keys')
  expect(readRules(JSON.stringify([{ ...ticket, pattern: '"key":' }])).error).toBeUndefined()
  await view.setProps({ modelValue: JSON.stringify([ticket]) })
  await view.get('button.underline').trigger('click')
  expect(view.get('textarea').element.value).toBe(ticket.pattern)
})

test('never silently enables rules, and read-only views have no mutating actions', async () => {
  const view = mount(ScreenTextRules, { global })
  expect(view.emitted('update:modelValue')).toBeUndefined()
  await view.get('button').trigger('click')
  expect(view.emitted('update:modelValue')?.[0]).toEqual([[ticket]])
  await view.setProps({ modelValue: [ticket], readonly: true })
  expect(view.get('fieldset').attributes('disabled')).toBeDefined()
  expect(view.find('button').exists()).toBe(false)
})
