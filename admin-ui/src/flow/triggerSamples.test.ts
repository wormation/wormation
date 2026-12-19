import { create } from '@bufbuild/protobuf'
import { expect, test } from 'vitest'
import { TriggerInputContractSchema } from '@/gen/wormation/v1/flow_pb'
import { mappingFields, type SampleTrigger } from './triggerSamples'

const webhook: SampleTrigger = {
  id: 'orders', kind: 'trigger.webhook', behaviorVersion: 2, label: 'Orders', pinned: false, config: {},
  contract: create(TriggerInputContractSchema, { fields: [{ path: ['body'], valueType: 'any' }] }),
}

test('Webhook fields follow each order, with or without the request wrapper', () => {
  const event = { headers: { tag: ['a', 'b'] }, body: [{ id: 7 }, { id: 9, extra: true }, null] }
  const paths = (trigger: SampleTrigger) => mappingFields(trigger, event).map(row => row.path)
  expect(paths(webhook)).toContain('$("orders").linked().body.id')
  expect(paths(webhook)).toContain('$("orders").linked().headers.tag[0]')
  expect(paths({ ...webhook, behaviorVersion: 1 })).toContain('$run.input.body[0].id')
  expect(paths({ ...webhook, config: { useRawData: true } })).toEqual([
    '$("orders").linked().id', '$("orders").linked().extra', '$("orders").linked().value',
  ])
})

test('Kafka and Start suggest fields from one element, including nested array data', () => {
  const kafka = { ...webhook, kind: 'trigger.kafka', contract: create(TriggerInputContractSchema) }
  expect(mappingFields(kafka, { payload: [{ id: 1 }] })[1].path).toBe('$("orders").linked().payload.id')
  const start = { ...webhook, kind: 'trigger.start', contract: create(TriggerInputContractSchema, { itemInput: true }) }
  expect(mappingFields(start, [1, [2]]).map(row => row.path)).toEqual([
    '$("orders").linked().value', '$("orders").linked().value[0]',
  ])
})
