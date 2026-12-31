// @vitest-environment jsdom
import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { computed } from 'vue'

import { assistantClient } from '@/api/client'
import { AssistantPurpose, ChatResponseSchema, type ChatRequest } from '@/gen/wormation/v1/assistant_pb'
import { FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { expressionDraft } from '../assistant'
import { dataFields } from '../dataMapping'
import CodeAssistant from './CodeAssistant.vue'
import ExpressionAssistant from './ExpressionAssistant.vue'

vi.mock('@/api/client', () => ({
  assistantClient: { chat: vi.fn() }, errorMessage: (error: Error) => error.message,
}))
enableAutoUnmount(afterEach)
beforeEach(() => { vi.mocked(assistantClient.chat).mockReset() })

const flow = create(FlowSchema, { nodes: [{
  id: 'code', type: 'core.code', configJson: '{"mode":"all","source":"saved","keep":1}', pinDataJson: '{"main":[{"id":"private"}]}',
}] })

function answer(event: { status: string; message?: string; code?: string }, gate = Promise.resolve()) {
  vi.mocked(assistantClient.chat).mockImplementation(async function* () {
    yield create(ChatResponseSchema, { status: 'running' })
    await gate
    yield create(ChatResponseSchema, event)
  })
}
function assistant(available = true) {
  const wrapper = mount(CodeAssistant, {
    props: { nodeId: 'code', source: 'return $json;', mode: 'each', fields: dataFields([{ customer: 'secret' }], false, '') },
    global: { provide: { [expressionDraft]: computed(() => available ? () => flow : undefined) } },
  })
  const button = (text: string) => wrapper.findAll('button').find(b => b.text() === text)
  const request = () => vi.mocked(assistantClient.chat).mock.lastCall?.[0] as ChatRequest
  return { wrapper, button, request }
}

it('writes with the edited script and mode, and waits for review', async () => {
  answer({ status: 'succeeded', message: 'Adds a label.', code: 'return { label: 1 };\n' })
  const { wrapper, button, request } = assistant()
  expect(button('Ask')?.attributes('disabled')).toBeDefined()
  await wrapper.get('textarea').setValue('Add a label')
  await button('Ask')?.trigger('click')
  await flushPromises()
  expect(request()).toMatchObject({ purpose: AssistantPurpose.CODE, nodeId: 'code' })
  expect(request().draft?.nodes[0]?.pinDataJson).toBe('')
  expect(JSON.parse(request().draft?.nodes[0]?.configJson ?? '')).toEqual({ mode: 'each', source: 'return $json;', keep: 1 })
  expect(flow.nodes[0]?.configJson).toContain('saved')
  expect(request().prompt).toContain('Add a label')
  expect(request().prompt).toContain('customer (string)')
  expect(request().prompt).not.toContain('secret')
  expect(wrapper.text()).toContain('Adds a label.')
  expect(wrapper.emitted('use')).toBeUndefined()
  await button('Use script')?.trigger('click')
  expect(wrapper.emitted('use')).toEqual([['return { label: 1 };']])
})

it('omits pins from the inline expression request', async () => {
  answer({ status: 'succeeded', message: 'A field' })
  const wrapper = mount(ExpressionAssistant, {
    props: { nodeId: 'code', source: '$json.id', selection: { from: 0, to: 8 }, raw: true, valid: true },
    global: { provide: { [expressionDraft]: computed(() => () => flow) } },
  })
  await wrapper.get('input').trigger('keydown.enter')
  await flushPromises()
  expect(vi.mocked(assistantClient.chat).mock.lastCall?.[0]).toMatchObject({
    purpose: AssistantPurpose.EXPRESSION, draft: { nodes: [{ pinDataJson: '' }] },
  })
})

it('leaves out field names on request and never suggests while explaining', async () => {
  answer({ status: 'succeeded', message: 'Returns the item.', code: 'return {};' })
  const { wrapper, button, request } = assistant()
  await wrapper.get('input[type=checkbox]').setValue(false)
  await button('Explain')?.trigger('click')
  await button('Ask')?.trigger('click')
  await flushPromises()
  expect(request().prompt).not.toContain('customer')
  expect(wrapper.text()).toContain('Returns the item.')
  expect(button('Use script')).toBeUndefined()
})

it('fixes with the last error and shows failures', async () => {
  answer({ status: 'failed', message: 'Model offline' })
  const { wrapper, button, request } = assistant()
  await wrapper.setProps({ error: 'Error: x (unknown at :1:7)' })
  await button('Fix')?.trigger('click')
  expect(wrapper.text()).toContain('Includes the error of your last test.')
  await button('Ask')?.trigger('click')
  await flushPromises()
  expect(request().prompt).toContain('Error: x (unknown at :1:7)')
  expect(wrapper.get('[role=status]').text()).toBe('Model offline')
})

it('drops answers after an edit or Stop', async () => {
  for (const cancel of ['edit', 'stop']) {
    let finish = () => {}
    answer({ status: 'succeeded', message: 'Late', code: 'late' }, new Promise(resolve => { finish = resolve }))
    const { wrapper, button } = assistant()
    await button('Fix')?.trigger('click')
    await button('Ask')?.trigger('click')
    await flushPromises()
    if (cancel === 'edit') await wrapper.setProps({ source: 'return {};' })
    else await button('Stop')?.trigger('click')
    expect(vi.mocked(assistantClient.chat).mock.lastCall?.[1]?.signal?.aborted).toBe(true)
    finish()
    await flushPromises()
    expect(wrapper.text()).not.toContain('Late')
    expect(button('Ask')).toBeDefined()
  }
})

it('explains how to enable a missing assistant', () => {
  const { wrapper, button } = assistant(false)
  expect(wrapper.text()).toContain('Ask a tenant admin')
  expect(button('Ask')).toBeUndefined()
})
