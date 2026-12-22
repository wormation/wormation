import { mount } from '@vue/test-utils'
import { expect, test } from 'vitest'
import TemplateKeyValueField from './TemplateKeyValueField.vue'

const props = { inputId: 'http-query', label: 'Query parameters', nodeId: 'http' }
const global = { stubs: { ExpressionEditor: true, ExpressionButton: true } }

test('deleting a duplicate leaves the following cell in expression mode without persisting UI state', async () => {
  const pair = { name: 'q', value: '' }
  const field = mount(TemplateKeyValueField, { props: { ...props, modelValue: [pair, pair] }, global })
  const cell = field.get('[aria-label="Query parameters 2 Value"]')
  const expression = cell.findAll('button').find(button => button.text() === 'Expression')
  if (!expression) throw Error('Missing cell mode switch')
  await expression.trigger('click')
  await field.get('[aria-label="Remove Query parameters 1"]').trigger('click')
  expect(field.emitted('update:modelValue')).toEqual([[[pair]]])
  await field.setProps({ modelValue: [pair] })
  expect(field.get('[aria-label="Query parameters 1 Value"]').find('expression-editor-stub').exists()).toBe(true)
  expect(field.get('[aria-label="Query parameters 1 Name"]').find('input').exists()).toBe(true)
})

test('template conversion requires confirmation and saves escaped literal braces', async () => {
  const pair = { name: 'tag', value: '{{ $json.id }}' }
  const field = mount(TemplateKeyValueField, { props: { ...props, modelValue: [pair] }, global })
  const cell = field.get('[aria-label="Query parameters 1 Value"]')
  const plain = cell.findAll('button').find(button => button.text() === 'Plain')
  if (!plain) throw Error('Missing Plain button')
  await plain.trigger('click')
  expect(field.emitted('update:modelValue')).toBeUndefined()
  await cell.get('[aria-label="Convert expression to plain text"] button').trigger('click')
  expect(field.emitted('update:modelValue')).toEqual([[[{ name: 'tag', value: '{{ ("{{ $json.id }}") }}' }]]])
})

test('a read-only row displays templates and disables plain input', () => {
  const field = mount(TemplateKeyValueField, {
    props: { ...props, readonly: true, modelValue: [{ name: '{{ $json.key }}', value: 'fixed' }] }, global,
  })
  expect(field.get('code').text()).toBe('{{ $json.key }}')
  expect(field.get('input').element.disabled).toBe(true)
  expect(field.find('button').exists()).toBe(false)
})
