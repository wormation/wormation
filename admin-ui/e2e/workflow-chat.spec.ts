import { randomUUID } from 'node:crypto'

import { create } from '@bufbuild/protobuf'
import { Code, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'

import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { DataPolicy, FlowEdgeSchema, FlowNodeSchema, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'
import { ChatTurnStatus, WorkflowChatService } from '../src/gen/wormation/v1/workflow_chat_pb'

test('published workflow chat persists replies and isolates participants and errors', async ({ page, baseURL }) => {
  test.setTimeout(75_000)
  if (!baseURL) throw new Error('Workflow Chat requires a Playwright base URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const flows = createClient(FlowService, transport)
  const versions = createClient(VersionService, transport)
  const runs = createClient(RunService, transport)
  const chat = createClient(WorkflowChatService, transport)
  const team = createClient(TeamService, transport)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const login = await auth.login(account)
  if (!login.user) throw new Error('Expected the signed-in user')
  const caller = { headers: { Authorization: `Bearer ${login.token}` } }
  const expectedTenantId = login.user.tenantId
  const listRequest = { expectedTenantId }
  const name = 'Chat reply fixture'
  const trigger = create(FlowNodeSchema, { id: 'chat', type: 'trigger.conversation', configJson: '{}' })
  const reply = (text: string) => create(FlowNodeSchema, { id: 'reply', type: 'core.conversationReply', configJson: JSON.stringify({ text }) })
  const edge = (from: string, to: string) => create(FlowEdgeSchema, { from, to })
  const replyMarkdown = [
    'Received {{ $json.message }} / {{ $json.conversationId }}',
    '',
    '## Run summary',
    '',
    '| Status |',
    '| --- |',
    '| **Complete** |',
    '',
    '```text',
    '  indented code',
    '```',
    '',
    '<span>Raw HTML</span>',
    '',
    '[Report](https://example.test/report)',
    '',
    '[invalid link](file:///example.txt)',
    '',
    '![Report preview](https://example.test/preview.png)',
  ].join('\n')
  const saved = await flows.saveFlow({
    flow: { name, nodes: [trigger, reply(replyMarkdown)], edges: [edge('chat', 'reply')], settings: { dataPolicy: DataPolicy.NONE } },
  }, caller)
  if (!saved.flow) throw new Error('Expected the saved chat workflow')
  const flow = saved.flow
  const flowId = flow.id
  const publication = await versions.publishFlow({ flowId, expectedDraftVersion: flow.draftVersion }, caller)
  if (!publication.flow) throw new Error('Expected the published chat workflow')
  const active = { flowId, expectedPublishedVersion: publication.flow.publishedVersion }
  expect((await chat.listChatWorkflows(listRequest, caller)).workflows).not.toContainEqual(expect.objectContaining({ id: flowId }))
  await versions.setFlowActive({ ...active, enabled: true }, caller)

  await page.goto('/chat')
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const workflowPicker = page.getByRole('combobox', { name: 'Workflow', exact: true })
  await expect(workflowPicker).toBeEnabled()
  await workflowPicker.click()
  await page.getByRole('option', { name, exact: true }).click()
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('first')
  await message.press('Enter')
  await expect(message).toHaveValue('first\n')
  await message.fill('first')
  await message.press('Meta+Enter')
  const transcript = page.getByRole('log', { name: 'Chat transcript' })
  await expect(transcript.getByText(/^Received first/)).toBeVisible()
  const conversationId = new URL(page.url()).pathname.split('/').at(-1)
  if (!conversationId) throw new Error('Expected the conversation ID in the URL')
  await expect(transcript.getByText(`Received first / ${conversationId}`)).toBeVisible()
  await expect(transcript.getByRole('heading', { name: 'Run summary', level: 2 })).toBeVisible()
  await expect(transcript.getByRole('table').locator('strong')).toHaveText('Complete')
  await expect(transcript.locator('pre > code')).toHaveJSProperty('textContent', '  indented code\n')
  await expect(transcript.getByText('<span>Raw HTML</span>', { exact: true })).toBeVisible()
  await expect(transcript.getByRole('link', { name: 'Report', exact: true })).toHaveAttribute('href', 'https://example.test/report')
  await expect(transcript.locator('a[href]').filter({ hasText: 'invalid link' })).toHaveCount(0)
  await expect(transcript.getByText('Report preview', { exact: true })).toBeVisible()
  await expect(transcript.getByRole('img')).toHaveCount(0)
  const newConversation = page.getByRole('button', { name: 'New conversation' })
  await message.fill('unsent reply')
  await newConversation.click()
  await expect(page).toHaveURL(/\/chat$/)
  await expect(transcript).toBeHidden()
  await expect(message).toHaveValue('')
  await expect(workflowPicker).toHaveText('Choose a workflow')
  await workflowPicker.click()
  await page.getByRole('option', { name, exact: true }).click()
  await message.fill('unsent first message')
  await newConversation.click()
  await expect(message).toHaveValue('')
  await expect(workflowPicker).toHaveText('Choose a workflow')
  await page.getByRole('link').filter({ hasText: name }).click()
  await expect(transcript.getByText(`Received first / ${conversationId}`)).toBeVisible()
  await message.fill('second')
  await message.press('Control+Enter')
  await expect(transcript.getByText(`Received second / ${conversationId}`)).toBeVisible()
  await page.reload()
  await expect(transcript.getByText(`Received first / ${conversationId}`)).toBeVisible()
  await expect(transcript.getByText(`Received second / ${conversationId}`)).toBeVisible()
  await expect(transcript.getByRole('heading', { name: 'Run summary', level: 2 })).toHaveCount(2)
  const { runs: executed } = await runs.listRuns({ flowId }, caller)
  expect(executed).toHaveLength(2)
  for (const run of executed) {
    const data = await runs.getNodeData({ runId: run.id, nodeId: 'reply', side: DataSide.OUTPUT }, caller)
    expect(data.dataDiscarded).toBe(true)
  }

  const another = { email: 'other-chat-operator@example.test', password: 'browser-operator-password' }
  const { token } = await team.invite({ email: another.email, role: 'operator' }, caller)
  await team.redeemInvitation({ token, displayName: 'Another operator', password: another.password })
  const otherSession = await auth.login(another)
  const outsider = { headers: { Authorization: `Bearer ${otherSession.token}` } }
  const get = { expectedTenantId, conversationId }
  const next = {
    expectedTenantId,
    target: { case: 'conversationId' as const, value: conversationId },
    messageId: randomUUID(),
    message: 'third',
  }
  expect((await chat.listConversations(listRequest, outsider)).conversations).toEqual([])
  await expect(chat.getConversation(get, outsider)).rejects.toMatchObject({ code: Code.NotFound })
  await expect(chat.sendChatMessage(next, outsider)).rejects.toMatchObject({ code: Code.NotFound })
  await expect(chat.deleteConversation(get, outsider)).rejects.toMatchObject({ code: Code.NotFound })
  await expect(chat.getConversation({ ...get, expectedTenantId: randomUUID() }, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
  await expect(chat.deleteConversation({ ...get, expectedTenantId: randomUUID() }, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })

  const failing = await flows.saveFlow({
    flow: { ...flow, nodes: [trigger, reply('{{ privateFixtureError() }}')] },
    expectedDraftVersion: flow.draftVersion,
  }, caller)
  if (!failing.flow) throw new Error('Expected the saved failing workflow')
  await versions.publishFlow({ ...active, expectedDraftVersion: failing.flow.draftVersion }, caller)
  const accepted = await chat.sendChatMessage(next, caller)
  expect(await chat.sendChatMessage(next, caller)).toEqual(accepted)
  await expect(transcript.getByText('The workflow could not reply.')).toHaveCount(0)
  await page.reload()
  await expect(transcript.getByText('The workflow could not reply.')).toBeVisible()
  await expect(transcript).not.toContainText('privateFixtureError')
  expect((await runs.listRuns({ flowId }, caller)).runs).toHaveLength(3)

  const waiting = await flows.saveFlow({
    flow: {
      ...failing.flow,
      nodes: [trigger, create(FlowNodeSchema, { id: 'wait', type: 'core.wait', configJson: '{"amount":1,"unit":"days"}' }), reply('Late reply')],
      edges: [edge('chat', 'wait'), edge('wait', 'reply')],
    },
    expectedDraftVersion: failing.flow.draftVersion,
  }, caller)
  if (!waiting.flow) throw new Error('Expected the saved waiting workflow')
  const waitingPublication = await versions.publishFlow({
    flowId,
    expectedDraftVersion: waiting.flow.draftVersion,
    expectedPublishedVersion: failing.flow.draftVersion,
  }, caller)
  if (!waitingPublication.flow) throw new Error('Expected the published waiting workflow')
  await chat.sendChatMessage({ ...next, messageId: randomUUID(), message: 'cancel this' }, caller)
  await expect(chat.sendChatMessage({ ...next, messageId: randomUUID() }, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
  const { runs: latest } = await runs.listRuns({ flowId, limit: 1 }, caller)
  const cancel = latest[0]
  if (!cancel) throw new Error('Expected the run to cancel')
  await expect.poll(async () => (await runs.getRun({ runId: cancel.id }, caller)).state?.run?.status).toBe('waiting')
  await runs.cancelRun({ runId: cancel.id }, caller)
  await expect.poll(async () => (await chat.getConversation(get, caller)).turns.at(-1)?.status).toBe(ChatTurnStatus.CANCELLED)
  await page.reload()
  await expect(transcript.getByText('The workflow run was cancelled.')).toBeVisible()

  const firstSend = {
    expectedTenantId,
    target: { case: 'workflowId' as const, value: flowId },
    messageId: randomUUID(),
    message: 'Keep this run after deleting its transcript',
  }
  const { conversationId: otherId } = await chat.sendChatMessage(firstSend, caller)
  const { runs: [pendingRun] } = await runs.listRuns({ flowId, limit: 1 }, caller)
  if (!pendingRun) throw new Error('Expected the new conversation run')
  const getPendingRun = async () => (await runs.getRun({ runId: pendingRun.id }, caller)).state?.run?.status
  await expect.poll(getPendingRun).toBe('waiting')

  await versions.setFlowActive({ flowId, expectedPublishedVersion: waitingPublication.flow.publishedVersion, enabled: false }, caller)
  await expect(chat.sendChatMessage({ ...next, messageId: randomUUID() }, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
  expect((await chat.getConversation(get, caller)).turns).toHaveLength(4)

  const oldUrl = page.url()
  const deleteButton = page.getByRole('region', { name: 'Conversation', exact: true })
    .getByRole('button', { name: 'Delete conversation', exact: true })
  const confirmDelete = page.getByRole('alertdialog')
  await deleteButton.click()
  await confirmDelete.getByRole('button', { name: 'Cancel' }).click()
  await expect(confirmDelete).toBeHidden()
  await expect(transcript.getByText('first', { exact: true })).toBeVisible()
  await deleteButton.click()
  await confirmDelete.getByRole('button', { name: 'Delete conversation' }).click()
  await expect(page).toHaveURL(/\/chat$/)
  await expect(page.locator(`a[href="/chat/${conversationId}"]`)).toHaveCount(0)
  await expect(page.locator(`a[href="/chat/${otherId}"]`)).toBeVisible()
  await page.reload()
  await expect(page.locator(`a[href="/chat/${otherId}"]`)).toBeVisible()
  await expect(page.locator(`a[href="/chat/${conversationId}"]`)).toHaveCount(0)
  await page.goto(oldUrl)
  await expect(page.getByRole('alert')).toContainText('conversation not found')
  await expect(chat.sendChatMessage(next, caller)).rejects.toMatchObject({ code: Code.NotFound })
  await chat.deleteConversation(get, caller)

  // Deleting a pending conversation leaves its execution cancellable.
  await chat.deleteConversation({ expectedTenantId, conversationId: otherId }, caller)
  expect(await getPendingRun()).toBe('waiting')
  await runs.cancelRun({ runId: pendingRun.id }, caller)
  expect(await getPendingRun()).toBe('cancelled')
  await versions.setFlowActive({ flowId, expectedPublishedVersion: waitingPublication.flow.publishedVersion, enabled: true }, caller)
  await expect(chat.sendChatMessage(firstSend, caller)).rejects.toMatchObject({ code: Code.NotFound })
  expect((await chat.listConversations(listRequest, caller)).conversations).toEqual([])
  expect((await runs.listRuns({ flowId }, caller)).runs).toHaveLength(5)
})

test('map Workflow Chat input and enable per-conversation memory from the editor', async ({ page, baseURL }) => {
  if (!baseURL) throw new Error('Workflow Chat requires a Playwright base URL')
  const transport = createTestTransport(baseURL)
  const auth = createClient(AuthService, transport)
  const flows = createClient(FlowService, transport)
  const runs = createClient(RunService, transport)
  const chat = createClient(WorkflowChatService, transport)
  const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
  const login = await auth.login(account)
  if (!login.user) throw new Error('Expected the signed-in user')
  const caller = { headers: { Authorization: `Bearer ${login.token}` } }
  const credentials = createClient(CredentialService, transport)
  const { credential } = await credentials.createCredential({
    name: 'Chat authoring fixture',
    type: 'openAiApi',
    fields: { apiKey: 'fixture-key', baseUrl: 'http://127.0.0.1:18382/v1' },
  }, caller)
  if (!credential) throw new Error('Expected the fixture credential')
  const { flow } = await flows.saveFlow({
    flow: {
      name: 'Chat authoring fixture',
      nodes: [
        create(FlowNodeSchema, { id: 'chat', type: 'trigger.conversation', x: 100, y: 120 }),
        create(FlowNodeSchema, {
          id: 'transform', type: 'core.set', x: 400, y: 120,
          configJson: '{"assignments":[{"name":"normalized","value":"{{ $json.message }}"}],"keepOnlySet":true}',
        }),
        create(FlowNodeSchema, {
          id: 'agent', name: 'Chat agent', type: 'ai.agent', x: 700, y: 120,
          configJson: JSON.stringify({ credential: credential.id, prompt: '' }),
        }),
        create(FlowNodeSchema, { id: 'manual', type: 'trigger.start', x: 100, y: 360 }),
        create(FlowNodeSchema, {
          id: 'manualAgent', name: 'Manual agent', type: 'ai.agent', x: 400, y: 360,
          configJson: JSON.stringify({ credential: credential.id }),
        }),
      ],
      edges: [
        create(FlowEdgeSchema, { from: 'chat', to: 'transform' }),
        create(FlowEdgeSchema, { from: 'transform', to: 'agent' }),
        create(FlowEdgeSchema, { from: 'manual', to: 'manualAgent' }),
      ],
    },
  }, caller)
  if (!flow) throw new Error('Expected the saved workflow')
  const flowId = flow.id
  const listRequest = { expectedTenantId: login.user.tenantId }
  const history = await chat.listConversations(listRequest, caller)

  await page.goto(`/flows/${flowId}`)
  await page.getByLabel('Email', { exact: true }).fill(account.email)
  await page.getByLabel('Password', { exact: true }).fill(account.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  const tile = (name: string) => page.getByRole('region', { name: 'Flow canvas' })
    .locator('.rm-node').filter({ has: page.getByText(name, { exact: true }) }).locator('.node-tile')
  const memory = page.getByRole('button', { name: 'Remember this conversation' })
  const chatInput = page.getByRole('region', { name: 'Trigger input' })
  await tile('Manual agent').dblclick()
  await expect(page.getByRole('textbox', { name: 'Session key (optional)', exact: true })).toBeVisible()
  await expect(memory).toHaveCount(0)
  await expect(chatInput.getByRole('button', { name: /^conversationId/ })).toHaveCount(0)
  await tile('Chat agent').dblclick()
  await expect(chatInput.getByRole('button', { name: 'conversationId' })).toBeVisible()
  const prompt = page.getByRole('textbox', { name: 'Input text', exact: true })
  await prompt.focus()
  await chatInput.getByRole('button', { name: /^message / }).click()
  const promptExpression = page.locator('.cm-content[aria-label="Input text"]')
  await expect(promptExpression).toHaveText('{{ $run.input.message }}')
  await promptExpression.fill('{{ $run.input.')
  await promptExpression.press('Control+Space')
  const messageOption = page.getByRole('option', { name: /^message/ })
  await expect(messageOption).toBeVisible()
  await page.keyboard.type('con')
  // Wait for the completion list to reflect the new prefix before accepting it.
  await expect(messageOption).toBeHidden()
  await expect(page.getByRole('option', { name: /^conversationId/ })).toHaveAttribute('aria-selected', 'true')
  await page.keyboard.press('Enter')
  await expect(promptExpression).toHaveText('{{ $run.input.conversationId')
  await promptExpression.fill('{{ $run.input.message }}')

  await memory.click()
  const key = page.locator('.cm-content[aria-label="Session key (optional)"]')
  await expect(key).toHaveText('{{ $run.input.conversationId }}')
  await expect(memory).toHaveCount(0)

  const manualInput = '{"marker":"manual"}'
  const runInputButton = page.getByRole('button', { name: 'Run input', exact: true })
  await runInputButton.click()
  await page.getByLabel('Run input JSON').fill(manualInput)
  await page.keyboard.press('Escape')
  await chatInput.getByRole('button', { name: 'Generate example' }).click()
  await expect(chatInput.getByRole('status')).toContainText('Example values')
  await page.getByRole('button', { name: 'Load input', exact: true }).click()
  await expect(page.getByText('Not run', { exact: true })).toBeVisible()
  const { runs: [loaded] } = await runs.listRuns({ flowId }, caller)
  if (!loaded) throw new Error('Expected the sample input run')
  const { state } = await runs.getRun({ runId: loaded.id }, caller)
  expect(state?.run?.status).toBe('succeeded')
  expect(state?.nodes.some(({ nodeId }) => nodeId === 'agent')).toBe(false)
  const { itemsJson } = await runs.getNodeData({ runId: loaded.id, nodeId: 'agent', side: DataSide.INPUT }, caller)
  expect(JSON.parse(itemsJson)).toEqual([{ normalized: 'Hello from Workflow Chat!' }])
  const { resultJson } = await flows.previewExpression({
    runId: loaded.id, nodeId: 'agent', expression: '{{ $run.input.conversationId }}',
  }, caller)
  expect(JSON.parse(resultJson)).toMatch(/^editor-test-[a-f0-9-]{36}$/)
  expect(await chat.listConversations(listRequest, caller)).toEqual(history)

  await runInputButton.click()
  await expect(page.getByLabel('Run input JSON')).toHaveValue(manualInput)
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save draft*', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save draft', exact: true })).toBeVisible()
  await page.reload()
  await tile('Chat agent').dblclick()
  await expect(key).toHaveText('{{ $run.input.conversationId }}')
  await expect(memory).toHaveCount(0)
})
