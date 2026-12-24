import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { expect, test, vi } from 'vitest'
import { flowClient } from '@/api/client'
import { DateFormatSchema, ExpressionFunctionSchema, PreviewExpressionResponseSchema, type PreviewExpressionResponse } from '@/gen/wormation/v1/flow_pb'
import { InternalColumnKind as Kind } from '@/gen/wormation/v1/table_pb'
import ColumnExpression from './ColumnExpression.vue'
import DateFormatReference from './DateFormatReference.vue'
import ExpressionDialog from './ExpressionDialog.vue'
import { databaseTarget, dateRecipes, isBareClock, tableTarget } from './dateExpressions'

vi.mock('@/api/client', () => ({ flowClient: { previewExpression: vi.fn() }, errorMessage: String }))

test('Now shows the flow offset in text and the UTC instant for an Internal Table timestamp', () => {
  const text = dateRecipes('flow', undefined, [], 'Europe/Berlin')
  const timestamp = dateRecipes('flow', tableTarget(Kind.TIMESTAMP), [], 'Europe/Berlin')
  expect(text[0]).toMatchObject({ example: '$now', result: '2026-03-05T14:08:09+01:00' })
  expect(timestamp[0]).toMatchObject({ example: '$now', result: '2026-03-05T13:08:09+00:00' })
})

test('local recipes distinguish the inherited flow zone from explicitly choosing UTC', () => {
  const functions = ['toDateString', 'toTimeString', 'toDateTimeString']
    .map(name => create(ExpressionFunctionSchema, { name }))
  const target = tableTarget(Kind.DATETIME)
  const inherited = dateRecipes('flow', target, functions, 'Europe/Berlin')
  const utc = dateRecipes('UTC', target, functions, 'Europe/Berlin')
  for (const fn of functions) {
    expect(inherited.map(r => r.example)).toContain(`$now.${fn.name}()`)
    expect(utc.map(r => r.example)).toContain(`$now.${fn.name}("UTC")`)
  }
  expect(inherited[0]).toMatchObject({ example: '$now', result: '2026-03-05T14:08:09' })
  expect(utc[0]).toEqual(inherited[0])
  expect(utc[1]).toMatchObject({ example: '$now.toDateTimeString("UTC")', result: '2026-03-05T13:08:09' })
  const berlin = dateRecipes('Europe/Berlin', target, functions)
  expect(berlin[0]?.example).toBe('$now')
  expect(berlin).toContainEqual(expect.objectContaining({
    example: '$now.toDateTimeString("Europe/Berlin")', result: '2026-03-05T14:08:09',
  }))
  const partial = dateRecipes('Europe/Berlin', target, functions.slice(0, 1)).map(r => r.example)
  expect(partial).toContain('$now.toDateString("Europe/Berlin")')
  expect(partial).toContain('formatDate($now, "%H:%M:%S", "Europe/Berlin")')
})

test('Oracle DATE keeps time and zoned timestamp expressions include an offset', () => {
  for (const type of ['DATE', 'TIMESTAMP(6)']) {
    expect(databaseTarget('integration.oracle', type)).toEqual({ kind: Kind.DATETIME, internal: false })
  }
  for (const type of ['TIMESTAMP(9) WITH TIME ZONE', 'TIMESTAMP WITH LOCAL TIME ZONE']) {
    expect(databaseTarget('integration.oracle', type)).toEqual({ kind: Kind.TIMESTAMP, internal: false })
  }
})

test('only known temporal Internal Table types enable validation', () => {
  expect(tableTarget(Kind.VARCHAR)).toBeUndefined()
  for (const [kind, type, clock, expression, result] of [
    [Kind.TIMESTAMP, 'timestamptz', '2026-03-05T13:08:09+00:00', '$now', '2026-03-05T13:08:09+00:00'],
    [Kind.DATE, 'date', '2026-03-05', 'today("Europe/Berlin")', '2026-03-05'],
    [Kind.TIME, 'time without time zone', '13:08:09', 'formatDate($now, "%H:%M:%S", "Europe/Berlin")', '14:08:09'],
    [Kind.DATETIME, 'timestamp(6) without time zone', '2026-03-05T13:08:09', 'formatDate($now, "%Y-%m-%dT%H:%M:%S", "Europe/Berlin")', '2026-03-05T14:08:09'],
  ] as const) {
    const target = tableTarget(kind)
    const postgres = databaseTarget('integration.postgres', type)
    expect(target).toEqual({ kind, internal: true })
    expect(postgres).toEqual({ kind, internal: false })
    expect(databaseTarget('integration.mysql', type)).toBeUndefined()
    const recipes = dateRecipes('Europe/Berlin', target)
    expect(recipes[0]).toMatchObject({ example: '$now', result: clock, kind })
    expect(recipes).toContainEqual(expect.objectContaining({ example: expression, result }))
    expect(dateRecipes('Europe/Berlin', postgres)[0]).toMatchObject({ example: expression, result })
    expect(isBareClock(' $now ', target)).toBe(true)
    expect(isBareClock('now()', target)).toBe(true)
    expect(isBareClock('$nowZ', target)).toBe(false)
    expect(isBareClock('$now', postgres)).toBe(false)
  }
  expect(isBareClock('$now', tableTarget(Kind.TEXT))).toBe(false)
  expect(databaseTarget('integration.postgres', 'unknown')).toBeUndefined()
  expect(databaseTarget('integration.postgres', 'time with time zone')).toBeUndefined()
})

test('read-only mappings show the source without authoring controls', () => {
  const wrapper = mount(ColumnExpression, { props: {
    nodeId: 'clock', label: 'created_at', modelValue: '{{ $now }}', readonly: true, target: tableTarget(Kind.TIMESTAMP),
  } })
  expect(wrapper.text()).toBe('{{ $now }}')
  expect(wrapper.find('button').exists()).toBe(false)
  expect(wrapper.emitted('update:modelValue')).toBeUndefined()
  wrapper.unmount()
})

test('a late preview cannot certify a changed target, and PostgreSQL only gets suggestions', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  const preview = vi.mocked(flowClient.previewExpression)
  let release: (response: PreviewExpressionResponse) => void = () => { throw new Error('Missing first preview') }
  preview.mockImplementationOnce(() => new Promise(resolve => { release = resolve }))
    .mockResolvedValueOnce(create(PreviewExpressionResponseSchema, { resultJson: '"local"', temporalError: 'Wrong format.' }))
    .mockResolvedValueOnce(create(PreviewExpressionResponseSchema, { resultJson: '"postgres"' }))
  const wrapper = mount(ExpressionDialog, {
    props: { nodeId: 'clock', value: '{{ $now }}', templateMode: true, column: true, target: tableTarget(Kind.TIMESTAMP) },
    global: { stubs: { ExpressionEditor: true, DialogContent: { template: '<div><slot /></div>' }, DialogTitle: true, DialogDescription: true } },
  })
  try {
    await vi.advanceTimersByTimeAsync(250)
    expect(preview.mock.calls[0]?.[0].temporalKind).toBe(Kind.TIMESTAMP)
    await wrapper.setProps({ target: tableTarget(Kind.DATETIME) })
    expect(preview.mock.calls[0]?.[1]?.signal?.aborted).toBe(true)
    await vi.advanceTimersByTimeAsync(250)
    expect(preview.mock.calls[1]?.[0].temporalKind).toBe(Kind.DATETIME)
    release(create(PreviewExpressionResponseSchema, { resultJson: '"stale"', temporalError: '' }))
    await flushPromises()
    expect(wrapper.text()).toContain('Date and time: Wrong format.')
    expect(wrapper.text()).not.toContain('stale')
    await wrapper.setProps({ target: databaseTarget('integration.postgres', 'timestamptz') })
    expect(wrapper.text()).not.toContain('Wrong format.')
    await vi.advanceTimersByTimeAsync(250)
    expect(preview.mock.calls[2]?.[0].temporalKind).toBeUndefined()
    expect(wrapper.text()).toContain('postgres')
    expect(wrapper.text()).not.toContain('Fits')
  } finally {
    wrapper.unmount()
    vi.useRealTimers()
  }
})

test('format help inserts an exact case-sensitive code and tolerates older catalogs', async () => {
  const wrapper = mount(DateFormatReference, { props: { query: '%M', formats: [], insertable: true } })
  expect(wrapper.text()).toContain('unavailable on this server')
  const formats = ['%H:%M', '%m', '%M', '%#z'].map(code => create(DateFormatSchema, {
    code, pattern: code === '%H:%M', parseOnly: code === '%#z',
  }))
  await wrapper.setProps({ formats })
  wrapper.vm.insertFirst()
  expect(wrapper.emitted('insert')).toEqual([[formats[2]]])
  await wrapper.setProps({ query: '%#z', mode: 'formatDate' })
  expect(wrapper.find('button').exists()).toBe(false)
  await wrapper.setProps({ mode: 'parseDate' })
  expect(wrapper.get('button').attributes('aria-label')).toBe('Insert %#z')
  wrapper.unmount()
})
