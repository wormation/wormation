import { create } from '@bufbuild/protobuf'
import { expect, test } from 'vitest'

import { InternalFieldSettingsSchema } from '@/gen/wormation/v1/table_pb'
import { choiceLabel, columnTypes, searchColumnTypes, settingsIssue } from './columnTypes'
import { Kind } from './values'

const labels = (query: string) => searchColumnTypes(query).map(({ choice }) => choiceLabel(choice))

test('offers every supported kind once, plus Checkbox', () => {
  const kinds = Object.values(Kind).filter((kind) => typeof kind === 'number' && kind !== Kind.UNSPECIFIED)
  const choices = columnTypes.map(({ choice }) => choice)
  expect(choices).toHaveLength(28)
  expect(new Set(choices)).toEqual(new Set([...kinds, 'checkbox']))
})

test('searches labels and aliases with exact labels first', () => {
  expect(labels('  DECIMAL ')).toEqual(['Decimal', 'Decimal number'])
  expect(labels('time')[0]).toBe('Time')
  expect(labels('date')[0]).toBe('Date')
  expect(labels('exact')).toEqual(['Decimal'])
  expect(labels('float')).toEqual(['Decimal number'])
  expect(labels('website')).toEqual(['URL'])
  expect(labels('relation')).toEqual(['Link to table'])
  expect(labels('timestamp')).toEqual(['Date and time', 'Date and time with time zone'])
  expect(labels('zone time')).toEqual(['Date and time with time zone'])
  expect(labels('nothing like this')).toEqual([])
  expect(labels('   ')).toEqual([])
})

test('finds the first invalid entry anywhere in a list', () => {
  const options = Array.from({ length: 100 }, (_, i) => ({ label: `Option ${i}`, key: `option_${i}` }))
  const select = (list: typeof options) => settingsIssue(Kind.SINGLE_SELECT, create(InternalFieldSettingsSchema, {
    presentation: { case: 'singleSelect', value: { options: list } },
  }))
  expect(select(options)).toBeUndefined()
  expect(select(options.map((o, i) => i === 72 ? { ...o, label: ' ' } : o))).toMatchObject({ index: 72, field: 'label' })
  expect(select(options.map((o, i) => i === 80 ? { ...o, label: 'OPTION 3' } : o))).toMatchObject({ index: 80, field: 'label' })
  expect(select(options.map((o, i) => i === 99 ? { ...o, key: 'Bad key' } : o))).toMatchObject({ index: 99, field: 'key' })
  expect(select(options.map((o, i) => i === 99 ? { ...o, key: 'option_0' } : o))).toMatchObject({ index: 99, field: 'key' })
  expect(settingsIssue(Kind.MULTI_SELECT)).toMatchObject({ field: 'add' })
  expect(settingsIssue(Kind.COLOR, create(InternalFieldSettingsSchema, {
    presentation: { case: 'color', value: { swatches: [{ color: '#AABBCC' }, { color: 'aabbcc' }] } },
  }))).toMatchObject({ index: 1, field: 'color' })
  expect(settingsIssue(Kind.DECIMAL, create(InternalFieldSettingsSchema, {
    presentation: { case: 'decimal', value: { precision: 3, scale: 4 } },
  }))).toMatchObject({ field: 'scale' })
  expect(settingsIssue(Kind.DECIMAL)).toBeUndefined()
})
