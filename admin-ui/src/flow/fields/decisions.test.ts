import { mount } from '@vue/test-utils'
import { expect, test } from 'vitest'
import { mappingNeighbors } from './mapping'
import { portLabel } from '../schema'
import { problem, questions, remapDecision } from './decisions'
import QuestionsField from './QuestionsField.vue'

const config = (values: string[]) => ({
  questions: [
    {
      type: 'choice',
      name: 'team',
      instructions: 'Pick a team',
      options: values.map((value) => ({ value })),
    },
    { type: 'score', name: 'rating', instructions: 'Rate', levels: [{ label: 'a' }, { label: 'b' }] },
  ],
  routeBy: 'team',
  uncertainOutput: true,
  outputField: 'triage',
})
const source = config(['orders', 'delivery', 'billing'])

test('numeric handles and pinned data follow reordered and deleted choices', () => {
  const moved = config(['billing', 'orders', 'delivery'])
  expect(portLabel('0', moved)).toBe('billing')
  const ports = ['0', '1', '2', 'uncertain', 'error']
  expect(ports.map(remapDecision(source, moved))).toEqual(['1', '2', '0', 'uncertain', 'error'])
  expect(ports.map(remapDecision(source, config(['orders', 'billing'])))).toEqual([
    '0',
    undefined,
    '1',
    'uncertain',
    'error',
  ])
  expect(ports.map(remapDecision(source, { ...source, uncertainOutput: false }))).toEqual([
    '0',
    '1',
    '2',
    undefined,
    'error',
  ])
  expect(ports.map(remapDecision(source, config(['orders', 'delivery', 'renamed'])))).toEqual(ports)
})

test('question rows are checked before editing and downstream suggestions include routed answers', () => {
  expect(questions({ questions: [{ name: 'a', type: 'choice', options: [null] }] })).toBeUndefined()
  for (const bad of [['x'], ['a', 'a'], ['a', '{{ $json }}']]) {
    const list = questions(config(bad))
    if (!list) throw new Error('Expected editable rows')
    expect(problem(list[0], list)).toMatch(/unique/)
  }
  const result = mappingNeighbors(
    'b',
    [{ id: 'a', data: { type: 'ai.decide', config: source } }],
    [{ source: 'a', sourceHandle: '1', target: 'b' }],
  )
  expect(result.resultFields?.map((f) => f.path.join('.'))).toEqual(
    expect.arrayContaining(['triage.team.answer', 'triage.rating.level']),
  )
})

test('rename updates route atomically and changing type requires a fresh selection', async () => {
  const props = { config: source, nodeId: 'a', routing: false, single: false }
  const wrapper = mount(QuestionsField, { props })
  await wrapper.get('input[aria-label="Question 1 name"]').setValue('owner')
  expect(wrapper.emitted('change')?.[0][0]).toMatchObject({ routeBy: 'owner' })
  await wrapper.get('button[aria-label="Duplicate question"]').trigger('click')
  expect(wrapper.emitted('change')?.[1][0]).toMatchObject({
    routeBy: 'team',
    questions: expect.arrayContaining([expect.objectContaining({ name: 'question3' })]),
  })
  await wrapper.get('article button[aria-expanded]').trigger('click')
  await wrapper.get('button[aria-label="Remove question"]').trigger('click')
  expect(wrapper.emitted('change')?.[2][0]).toMatchObject({ routeBy: '!team' })
  const editor = mount(QuestionsField, { props })
  await editor.findAll('button').find((b) => b.text() === 'Yes/No')?.trigger('click')
  expect(editor.emitted('change')?.[0][0]).toMatchObject({ routeBy: '!team' })
  const routing = mount(QuestionsField, {
    props: { ...props, routing: true, config: { ...source, routeBy: '!team' } },
  })
  expect(routing.get('[role=alert]').text()).toContain('Choose another')
  expect(routing.get('option[value=rating]').attributes('disabled')).toBeDefined()
  await routing.get('select').setValue('team')
  expect(routing.emitted('change')?.[0][0]).toEqual({ routeBy: 'team' })
})
