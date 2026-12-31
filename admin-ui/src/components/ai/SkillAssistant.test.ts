// @vitest-environment jsdom
import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { assistantClient } from '@/api/client'
import { AssistantPurpose, ChatResponseSchema } from '@/gen/wormation/v1/assistant_pb'
import SkillAssistant from './SkillAssistant.vue'

vi.mock('@/api/client', () => ({
  assistantClient: { chat: vi.fn() }, errorMessage: (error: Error) => error.message,
}))
enableAutoUnmount(afterEach)
const chat = vi.mocked(assistantClient.chat)
beforeEach(() => chat.mockReset())
const draft = {
  name: 'ticket', description: 'Support', instructions: 'Ask for the order number.',
  aliases: ['lookup'], purposes: { lookup: 'private hint' },
}

async function open() {
  const wrapper = mount(SkillAssistant, { props: { draft, version: 1, locked: true } })
  const click = async (label: string) => {
    const button = wrapper.findAll('button').find(b => b.text() === label)
    if (!button) throw new Error(`Missing ${label}`)
    await button.trigger('click')
    await flushPromises()
  }
  await click('Ask Flow Assistant')
  const ask = async (question: string) => {
    await wrapper.get('textarea').setValue(question)
    await click('Send')
  }
  return { wrapper, click, ask }
}

it('answers questions and bounds follow-ups without including tool purposes', async () => {
  chat.mockImplementation(async function* () {
    yield create(ChatResponseSchema, { status: 'succeeded', message: 'A support procedure.' })
  })
  const { wrapper, ask } = await open()
  expect(chat).not.toHaveBeenCalled()
  for (let i = 0; i < 5; i++) await ask(`Question ${i}`)
  const input = chat.mock.lastCall?.[0]
  expect(input).toMatchObject({
    purpose: AssistantPurpose.SKILL, skill: { aliases: ['lookup'], nameLocked: true, instructions: draft.instructions },
  })
  expect(input?.history).toHaveLength(6)
  expect(JSON.stringify(input)).not.toContain('private hint')
  expect(wrapper.text()).toContain('A support procedure.')
  expect(wrapper.text()).not.toContain('Apply')
})

it('rejects invalid proposals and leaves manual editing available after a provider failure', async () => {
  const { wrapper, ask } = await open()
  for (const change of [{ name: 'renamed' }, { instructions: ' ' }]) {
    chat.mockImplementation(async function* () {
      yield create(ChatResponseSchema, { status: 'succeeded', skillProposal: {
        name: draft.name, description: draft.description, instructions: draft.instructions, ...change,
      } })
    })
    await ask('Edit')
    expect(wrapper.find('[role=alert]').exists()).toBe(true)
    expect(wrapper.text()).not.toContain('Apply')
  }
  chat.mockImplementation(async function* () {
    yield create(ChatResponseSchema, { status: 'failed', message: 'Budget exhausted' })
  })
  await ask('Retry')
  expect(wrapper.get('[role=alert]').text()).toBe('Budget exhausted')
  expect(wrapper.emitted('change')).toBeUndefined()
})

it('aborts pending streams and ignores late replies on version changes and close', async () => {
  for (const action of ['version', 'close', 'unmount']) {
    const { wrapper, click, ask } = await open()
    let finish = () => {}
    const pending = new Promise<void>(resolve => { finish = resolve })
    chat.mockImplementation(async function* () {
      await pending
      yield create(ChatResponseSchema, { status: 'succeeded', message: 'Late reply' })
    })
    await ask('Edit')
    if (action === 'version') await wrapper.setProps({ version: 2 })
    else if (action === 'close') await click('Close Flow Assistant')
    else wrapper.unmount()
    expect(chat.mock.lastCall?.[1]?.signal?.aborted).toBe(true)
    finish()
    await flushPromises()
    if (action !== 'unmount') expect(wrapper.text()).not.toContain('Late reply')
  }
})
