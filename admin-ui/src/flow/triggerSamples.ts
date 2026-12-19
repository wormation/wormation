import { Code, ConnectError } from '@connectrpc/connect'
import { computed, onBeforeUnmount, ref, shallowRef, watch, type Ref } from 'vue'

import { flowClient, errorMessage } from '@/api/client'
import type { Flow, PrepareTriggerSampleRequest, TriggerInputContract, TriggerSample } from '@/gen/wormation/v1/flow_pb'

import { dataFields, fieldSegment, type DataField } from './dataMapping'
import { readInputSchema } from './fields/subflowInputSchema'

export interface SampleTrigger {
  id: string
  kind: string
  behaviorVersion?: number
  label: string
  contract: TriggerInputContract
  config: Record<string, unknown>
  pinned: boolean
}

export type SampleAction = PrepareTriggerSampleRequest['action']
export type TriggerMappingField = DataField & { declared: boolean }

function parse(text?: string): unknown {
  if (!text) return undefined
  try {
    return JSON.parse(text)
  } catch {
    return undefined
  }
}

function item(value: unknown): object {
  return value !== null && typeof value === 'object' && !Array.isArray(value) ? value : { value }
}

function sampleItems(input: unknown, field: 'body' | 'payload' | undefined, raw: boolean): unknown[] {
  if (input === undefined) return []
  if (field && input !== null && typeof input === 'object' && !Array.isArray(input)) {
    const value: unknown = Object.getOwnPropertyDescriptor(input, field)?.value
    if (value !== undefined) {
      if (raw) return sampleItems(value, undefined, false)
      // Avoid copying large headers into every preview row.
      if (Array.isArray(value)) return value.slice(0, 120).map(element => ({ ...input, [field]: element }))
    }
  }
  if (Array.isArray(input)) return input.slice(0, 120).map(item)
  return [input === null ? {} : item(input)]
}

export function mappingFields(trigger: SampleTrigger, input: unknown): TriggerMappingField[] {
  const field = trigger.behaviorVersion !== 2 ? undefined
    : trigger.kind === 'trigger.webhook' ? 'body' : trigger.kind === 'trigger.kafka' ? 'payload' : undefined
  const raw = field === 'body' && trigger.config.useRawData === true
  const perItem = trigger.contract.itemInput || field !== undefined
  const root = perItem ? `$(${JSON.stringify(trigger.id)}).linked()` : '$run.input'
  const declared: DataField[] = (raw ? [] : trigger.contract.fields).map(({ path, valueType, required, nullable, description }) => ({
    path: root + path.map(fieldSegment).join(''),
    label: path.at(-1) ?? '',
    depth: path.length - 1,
    type: nullable ? `${valueType} or null` : valueType,
    description: [description, required ? '' : 'Optional'].filter(Boolean).join(' · '),
  }))
  if (trigger.kind === 'trigger.subflow') {
    const schema = readInputSchema(trigger.config.inputSchema)
    if ('fields' in schema) {
      for (const field of schema.fields) {
        declared.push({
          path: root + fieldSegment(field.name),
          label: field.name,
          depth: 0,
          type: field.type,
          description: [field.description, field.required ? 'Required' : 'Optional'].filter(Boolean).join(' · '),
        })
      }
    }
  }
  const captured = dataFields(perItem ? sampleItems(input, field, raw) : [input], true, root)
  const fields = new Map<string, TriggerMappingField>(
    declared.map((field) => [field.path, { ...field, declared: true }]),
  )
  for (const value of captured) {
    const field = fields.get(value.path)
    fields.set(value.path, field ? { ...field, preview: value.preview } : { ...value, declared: false })
  }
  return [...fields.values()]
}

export function useTriggerSamples(
  draft: () => Flow,
  source: Readonly<Ref<SampleTrigger | undefined>>,
  scopeKey: (id: string) => string | undefined,
) {
  const sample = shallowRef<TriggerSample>()
  const webhookPath = ref('')
  const busy = ref(false)
  const error = ref('')
  const editing = ref(false)
  const example = ref('')
  const bound = shallowRef<{ id: string; key: string }>()
  let request: AbortController | undefined
  let pollTimer: ReturnType<typeof setTimeout> | undefined
  let expiryTimer: ReturnType<typeof setTimeout> | undefined
  const input = computed(() => {
    const current = source.value
    if (!current || bound.value?.id !== current.id || bound.value.key !== scopeKey(current.id)) return undefined
    return parse(editing.value ? example.value : sample.value?.inputJson)
  })
  const fields = computed(() => source.value ? mappingFields(source.value, input.value) : [])
  const canLoad = computed(() => {
    const current = source.value
    return !!current && !current.pinned && !editing.value && !busy.value
      && !error.value && sample.value?.status === 'ready' && sample.value.originalInput
      && bound.value?.id === current.id && bound.value.key === scopeKey(current.id)
  })

  function stopRequest() {
    request?.abort()
    request = undefined
    clearTimeout(pollTimer)
    clearTimeout(expiryTimer)
    busy.value = false
  }

  async function clear() {
    stopRequest()
    const id = sample.value?.id
    sample.value = undefined
    webhookPath.value = ''
    error.value = ''
    bound.value = undefined
    editing.value = false
    example.value = ''
    if (id) await flowClient.cancelTriggerSample({ sampleId: id }).catch(() => undefined)
  }

  function display(next: TriggerSample) {
    sample.value = next
    if (next.status === 'pending') return
    webhookPath.value = ''
    clearTimeout(expiryTimer)
    const remaining = Date.parse(next.expiresAt) - Date.now()
    if (Number.isFinite(remaining)) {
      expiryTimer = setTimeout(() => {
        if (sample.value?.id !== next.id) return
        sample.value = { ...next, status: 'expired', inputJson: undefined }
        editing.value = false
        example.value = ''
      }, Math.max(remaining, 0))
    }
  }

  function poll(next: TriggerSample, controller: AbortController) {
    if (next.status !== 'pending') return
    pollTimer = setTimeout(async () => {
      try {
        const { sample } = await flowClient.getTriggerSample({ sampleId: next.id }, { signal: controller.signal })
        if (controller.signal.aborted || !sample) return
        display(sample)
        poll(sample, controller)
      } catch (failure) {
        if (controller.signal.aborted) return
        if (ConnectError.from(failure).code === Code.NotFound) {
          display({ ...next, status: 'expired', inputJson: undefined })
        } else {
          error.value = errorMessage(failure)
        }
      }
    }, 750)
  }

  async function prepare(action: SampleAction) {
    const trigger = source.value
    const key = trigger && scopeKey(trigger.id)
    if (!trigger || !key || busy.value) return
    const previous = sample.value?.id
    stopRequest()
    const controller = new AbortController()
    request = controller
    bound.value = { id: trigger.id, key }
    busy.value = true
    error.value = ''
    webhookPath.value = ''
    try {
      // Free the caller's pending slot before opening a replacement capture.
      if (previous && sample.value?.status === 'pending') {
        await flowClient.cancelTriggerSample({ sampleId: previous }, { signal: controller.signal })
      }
      const canvas = draft()
      const response = await flowClient.prepareTriggerSample({
        flowId: canvas.id,
        triggerNodeId: trigger.id,
        draft: canvas,
        action,
      })
      if (!response.sample) return
      if (controller.signal.aborted) {
        await flowClient.cancelTriggerSample({ sampleId: response.sample.id }).catch(() => undefined)
        return
      }
      if (previous && previous !== response.sample.id) {
        void flowClient.cancelTriggerSample({ sampleId: previous }).catch(() => undefined)
      }
      webhookPath.value = response.webhookPath
      display(response.sample)
      if (action.case === 'generateExample' && response.sample.inputJson) {
        const value = parse(response.sample.inputJson)
        example.value = JSON.stringify(value, null, 2) ?? response.sample.inputJson
      }
      editing.value = false
      poll(response.sample, controller)
    } catch (failure) {
      if (!controller.signal.aborted) {
        if (sample.value?.status === 'pending') sample.value = undefined
        if (sample.value) display(sample.value)
        error.value = errorMessage(failure)
      }
    } finally {
      if (!controller.signal.aborted) busy.value = false
    }
  }

  function edit() {
    const current = source.value
    const key = current && scopeKey(current.id)
    if (!current || !key) return
    bound.value = { id: current.id, key }
    example.value = JSON.stringify(parse(sample.value?.inputJson) ?? {}, null, 2)
    editing.value = true
  }

  watch([source, () => bound.value && scopeKey(bound.value.id)], ([current, key]) => {
    if (bound.value && (key !== bound.value.key || (!!current && current.id !== bound.value.id))) void clear()
  })
  onBeforeUnmount(() => { void clear() })

  return { sample, webhookPath, busy, error, editing, example, fields, canLoad, prepare, clear, edit }
}
