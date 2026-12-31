import { enableAutoUnmount, mount } from '@vue/test-utils'
import { afterEach, expect, test } from 'vitest'
import ApprovalEditor from './ApprovalEditor.vue'

enableAutoUnmount(afterEach)

const priority = { key: 'priority', label: 'Priority', kind: 'choice', required: true,
  choices: [{ key: 'high', label: 'High' }, { key: 'low', label: 'Low' }] }
const amount = { key: 'amount', label: 'Amount', kind: 'number', min: 0, max: 10 }
const decisions = [
  { key: 'change', label: 'Change', description: 'Check {{ $json.id }}', fields: [priority, amount] },
  { key: 'refer', label: 'Refer', fields: [{ ...priority, label: 'Urgency',
    choices: [{ key: 'now', label: 'Now' }, { key: 'later', label: 'Later' }] }, { ...amount, label: 'Cost' }] },
]

function editor(outcomes: object[] = decisions, readonly = false) {
  const wrapper = mount(ApprovalEditor, {
    attachTo: document.body,
    props: { nodeId: 'gate', value: { includeAnswers: true, outcomes }, readonly },
    global: { stubs: { ExpressionModeField: true } },
  })
  const handle = (name: string) => wrapper.get<HTMLButtonElement>(`[aria-label="Reorder ${name}"]`)
  const order = (kind: string) => wrapper.findAll(`[aria-label^="Reorder ${kind} "]`).map(h => h.attributes('aria-label'))
  async function drag(from: string, to: string) {
    const dataTransfer = { setData() {} }
    await handle(from).trigger('dragstart', { dataTransfer })
    await handle(to).trigger('dragover', { dataTransfer })
    await handle(to).trigger('drop', { dataTransfer })
  }
  return { wrapper, handle, order, drag }
}

test.each([
  ['decision', 'Change', 'Refer'],
  ['input', 'Priority', 'Amount'],
  ['option', 'High', 'Low'],
])('moves a whole %s in both directions with drag and keyboard', async (kind, a, b) => {
  const { wrapper, handle, order, drag } = editor()
  const first = `${kind} ${a}`
  const last = `${kind} ${b}`
  const original = order(kind)
  const swapped = [original[1], original[0], ...original.slice(2)]
  const details = wrapper.findAll('details')[2].element
  details.open = true
  await drag(first, last)
  expect(order(kind)).toEqual(swapped)
  await drag(first, last)
  expect(order(kind)).toEqual(original)
  handle(first).element.focus()
  await handle(first).trigger('keydown', { key: 'ArrowDown' })
  expect(order(kind)).toEqual(swapped)
  expect(document.activeElement).toBe(handle(first).element)
  await handle(first).trigger('keydown', { key: 'ArrowUp' })
  expect(order(kind)).toEqual(original)
  expect(document.activeElement).toBe(handle(first).element)
  expect(details.open).toBe(true)
  expect(wrapper.emitted('change')).toHaveLength(4)
  expect(wrapper.emitted('change')?.at(-1)).toMatchObject([{ outcomes: [
    { key: 'approved' }, { key: 'rejected' }, ...decisions, { key: 'timeout' },
  ] }])
})

test('rejects drops across lists, fixed positions, cancelled and redundant moves', async () => {
  const { wrapper, handle, drag } = editor()
  await drag('input Priority', 'input Cost')
  await drag('option Low', 'option Now')
  await drag('option High', 'input Amount')
  await drag('decision Refer', 'decision Refer')
  await handle('decision Change').trigger('keydown', { key: 'ArrowUp' })
  await handle('decision Refer').trigger('keydown', { key: 'ArrowDown' })
  const dataTransfer = { setData() {} }
  await handle('decision Refer').trigger('dragstart', { dataTransfer })
  await handle('decision Change').trigger('dragover', { dataTransfer })
  expect(wrapper.find('details.insert-before').exists()).toBe(true)
  await handle('decision Refer').trigger('dragend')
  expect(wrapper.find('.insert-before, .opacity-50').exists()).toBe(false)
  await handle('decision Change').trigger('drop', { dataTransfer })
  expect(wrapper.emitted('change')).toBeUndefined()
})

test('keeps incomplete rows distinct and never persists UI identities', async () => {
  const { wrapper, handle, drag } = editor([{ key: '', label: '', description: 'First' }, {}])
  const first = handle('decision 1').element
  await drag('decision 1', 'decision 2')
  expect(handle('decision 2').element).toBe(first)
  expect(wrapper.emitted('change')?.[0]).toEqual([{ description: '', details: [], includeAnswers: true, outcomes: [
    { key: 'approved', label: 'Approve', description: '', fields: [] },
    { key: 'rejected', label: 'Reject', description: '', fields: [] },
    { key: '', label: '', description: '', fields: [] },
    { key: '', label: '', description: 'First', fields: [] },
    { key: 'timeout', label: 'Timeout', description: '', fields: [] },
  ] }])
})

test('omits handles for read-only and single-row lists', () => {
  expect(editor(decisions, true).wrapper.find('[draggable]').exists()).toBe(false)
  expect(editor([{ key: 'refer', label: 'Refer', fields: [amount] }]).wrapper.find('[draggable]').exists()).toBe(false)
})

test('moves across several decisions without changing fixed decisions or their inputs', async () => {
  const { wrapper, drag, order } = editor([
    { key: 'approved', label: 'Approve', fields: [amount, priority] },
    ...decisions, { key: 'hold', label: 'Hold' }, { key: 'return', label: 'Return' },
  ])
  await drag('decision Change', 'decision Return')
  expect(order('decision')).toEqual(['Refer', 'Hold', 'Return', 'Change'].map(name => `Reorder decision ${name}`))
  const approve = wrapper.findAll('details')[0]
  await approve.get('[aria-label="Reorder input Priority"]').trigger('keydown', { key: 'ArrowUp' })
  expect(wrapper.emitted('change')?.at(-1)).toMatchObject([{ outcomes: [
    { key: 'approved', fields: [priority, amount] }, { key: 'rejected' },
    decisions[1], { key: 'hold' }, { key: 'return' }, decisions[0], { key: 'timeout' },
  ] }])
})
