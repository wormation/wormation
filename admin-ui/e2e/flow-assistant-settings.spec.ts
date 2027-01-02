import { createServer } from 'node:http'
import { create, toBinary } from '@bufbuild/protobuf'
import { Code, createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'

import { assistantDraft } from '../src/flow/assistant'
import {
  AssistantPurpose, AssistantService, ChatRequestSchema, ChatResponseSchema,
  ApplyProposalRequestSchema, ApplyProposalResponseSchema,
} from '../src/gen/wormation/v1/assistant_pb'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { CredentialService } from '../src/gen/wormation/v1/credential_pb'
import { FlowSchema, FlowService } from '../src/gen/wormation/v1/flow_pb'
import { RunService } from '../src/gen/wormation/v1/run_pb'
import { TeamService } from '../src/gen/wormation/v1/team_pb'
import { ColorSchemeMode, SystemService } from '../src/gen/wormation/v1/system_pb'

import { releaseTestTenants } from './tenant-fixture'

releaseTestTenants('assistant-settings')

test('configure the tenant assistant, use the chosen model, and disable it', async ({ page, browser, baseURL }) => {
  test.setTimeout(90000)
  if (!baseURL) throw new Error('Missing test base URL')
  let guideRequest = ''
  let skillRequest = ''
  let explanationRequest = ''
  let dateRequest = ''
  let dateReply = ''
  const provider = createServer(async (request, response) => {
    if (request.method === 'GET' && request.url === '/v1/models') {
      response.writeHead(200, { 'Content-Type': 'application/json' })
      const data = Array.from({ length: 190 }, (_, i) => ({ id: `aws/chat-${i}` }))
      data.push({ id: 'budget-model' }, { id: 'deepseek/deepseek-v4.1-flash-1214' }, { id: 'dynamic/my-mistral-large' })
      response.end(JSON.stringify({ data }))
      return
    }
    let raw = ''
    for await (const chunk of request) raw += chunk
    const body: unknown = JSON.parse(raw)
    if (request.url !== '/v1/chat/completions' || typeof body !== 'object'
      || body === null || !('model' in body) || body.model !== 'budget-model') {
      response.writeHead(400).end()
      return
    }
    response.writeHead(200, { 'Content-Type': 'application/json' })
    const palette = {
      name: 'Forest', summary: 'Emerald buttons',
      tokens: {
        background: '#ffffff', foreground: '#111111', muted: '#eeeeee', card: '#ffffff',
        muted_foreground: '#555555', border: '#cccccc', primary: '#006644', primary_foreground: '#ffffff',
        secondary_accent: '#007755', control_border: '#999999', literal: '#441144',
        success: '#005511', info: '#223355', warning: '#663300', destructive: '#cc0011',
      },
    }
    if (raw.includes('How do I test a connection?')) guideRequest = raw
    if (raw.includes('Draft a shipping skill')) skillRequest = raw
    if (raw.includes('Explain this upload')) explanationRequest = raw
    if (dateReply) dateRequest = raw
    const content = raw.includes('How do I test a connection?') ? 'Check the tenant allowlist.'
      : raw.includes('Draft a shipping skill') ? JSON.stringify({
          answer: 'Review the shipping steps.',
          proposal: { name: 'shipping', description: 'Track shipments', instructions: 'Ask for the tracking number.' },
        })
      : dateReply ? dateReply
      : raw.includes('broken palette') ? '{"tokens":{}}'
      : raw.includes('Forest palette') ? JSON.stringify(palette) : '{"answer":"Budget model reply"}'
    response.end(JSON.stringify({ choices: [{ message: { content } }], usage: { prompt_tokens: 8, completion_tokens: 4 } }))
  })
  await new Promise<void>((resolve) => provider.listen(0, '127.0.0.1', resolve))
  try {
    const address = provider.address()
    if (typeof address !== 'object' || !address) throw new Error('Missing provider address')
    const transport = createTestTransport(baseURL)
    const account = { email: 'smoke@example.test', password: 'browser-smoke-password' }
    const auth = createClient(AuthService, transport)
    const login = await auth.login(account)
    const caller = { headers: { Authorization: `Bearer ${login.token}` } }
    const assistant = createClient(AssistantService, transport)
    const team = createClient(TeamService, transport)
    const tenantName = 'Assistant settings workspace'
    const { tenantId } = await team.createTenant({ name: tenantName, slug: 'assistant-settings' }, caller)
    await team.switchTenant({ tenantId }, caller)
    await team.updateTenantProfile({ name: tenantName, timezone: 'Asia/Tokyo' }, caller)
    const editorEmail = 'assistant-editor@example.test'
    const { token } = await team.invite({ email: editorEmail, role: 'editor' }, caller)
    await team.redeemInvitation({ token, displayName: 'Assistant editor', password: account.password })
    const editor = await auth.login({ email: editorEmail, password: account.password })
    const editorCaller = { headers: { Authorization: `Bearer ${editor.token}` } }
    const { flow } = await createClient(FlowService, transport).saveFlow({
      flow: { name: 'Assistant settings test', nodes: [{
        id: 'start', type: 'trigger.start',
        pinDataJson: JSON.stringify({ main: [{ marker: 'private-pin-499', data: 'a'.repeat(980000) }] }),
      }] },
    }, caller)
    if (!flow) throw new Error('Missing assistant test flow')
    const { credential } = await createClient(CredentialService, transport).createCredential({
      name: 'Assistant test provider',
      type: 'openAiApi',
      fields: { apiKey: 'fixture-only', baseUrl: `http://127.0.0.1:${address.port}/v1`, model: 'credential-default' },
    }, caller)
    if (!credential) throw new Error('Missing assistant test credential')
    await expect(assistant.saveAssistantSettings({
      settings: { enabled: true, credentialId: credential.id, model: ' ' },
    }, caller)).rejects.toMatchObject({ code: Code.InvalidArgument })

    await page.goto('/flows')
    await page.getByLabel('Email', { exact: true }).fill(account.email)
    await page.getByLabel('Password', { exact: true }).fill(account.password)
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await page.getByRole('button', { name: new RegExp(tenantName) }).click()
    await expect(page.getByRole('button', { name: `Active tenant: ${tenantName}`, exact: true })).toBeVisible()
    await page.goto('/admin/settings/flow-assistant')
    const toggle = page.getByRole('switch', { name: 'Enable Flow assistant' })
    await expect(toggle).not.toBeChecked()
    await toggle.click()
    const save = page.getByRole('button', { name: 'Save settings' })
    await expect(save).toBeDisabled()
    await page.getByRole('combobox', { name: 'AI provider credential' }).click()
    await page.getByRole('option', { name: 'Assistant test provider' }).click()
    await page.getByRole('button', { name: 'Find models' }).click()
    const models = page.getByRole('button', { name: 'Available models' })
    const search = page.getByPlaceholder('Search Available models…')
    await models.click()
    await expect(page.getByRole('option').first()).toHaveText('dynamic/my-mistral-large')
    await search.fill('Mistral')
    await page.getByRole('option', { name: 'dynamic/my-mistral-large' }).click()
    await expect(page.getByLabel('Default model', { exact: true })).toHaveValue('dynamic/my-mistral-large')
    await models.click()
    await search.fill('DeepSeek 1214')
    await page.getByRole('option', { name: 'deepseek/deepseek-v4.1-flash-1214' }).click()
    await expect(page.getByLabel('Default model', { exact: true })).toHaveValue('deepseek/deepseek-v4.1-flash-1214')
    await models.click()
    await search.fill('budget')
    await page.getByRole('option', { name: 'budget-model', exact: true }).click()
    await save.click()
    await expect(page.getByText('Flow assistant settings saved')).toBeVisible()
    expect((await assistant.getAssistantSettings({}, editorCaller)).settings?.model).toBe('budget-model')
    await expect(assistant.saveAssistantSettings({
      settings: { enabled: false },
    }, editorCaller)).rejects.toMatchObject({ code: Code.PermissionDenied })
    const originalTenant = await auth.login(account)
    expect((await assistant.getAssistantSettings({}, {
      headers: { Authorization: `Bearer ${originalTenant.token}` },
    })).settings?.enabled).toBe(false)

    const assistantButton = page.getByRole('button', { name: 'Flow assistant', exact: true })
    await expect(assistantButton).toBeVisible()
    const mixed = assistant.chat({ draft: flow, purpose: AssistantPurpose.GUIDE, prompt: 'Test', guideText: 'Help' }, caller)
    await expect(mixed[Symbol.asyncIterator]().next()).rejects.toMatchObject({ code: Code.InvalidArgument })
    const mixedUpgrade = assistant.chat({
      purpose: AssistantPurpose.GUIDE, prompt: 'Test', guideText: 'Help',
      upgrades: [{ nodeId: 'private-node', source: 'old', target: 'new' }],
    }, caller)
    await expect(mixedUpgrade[Symbol.asyncIterator]().next()).rejects.toMatchObject({ code: Code.InvalidArgument })
    for (const input of [
      { purpose: AssistantPurpose.SKILL, skill: {}, draft: flow },
      { purpose: AssistantPurpose.GUIDE, skill: {}, guideText: 'Help' },
      { purpose: AssistantPurpose.SKILL, skill: {}, nodeId: 'private-node' },
      { purpose: AssistantPurpose.SKILL },
    ]) {
      const stream = assistant.chat({ ...input, prompt: 'Test' }, caller)
      await expect(stream[Symbol.asyncIterator]().next()).rejects.toMatchObject({ code: Code.InvalidArgument })
    }
    let skillJob = ''
    for await (const event of assistant.chat({
      purpose: AssistantPurpose.SKILL, skill: {}, prompt: 'What is a skill?',
    }, editorCaller)) {
      if (event.status === 'succeeded') skillJob = event.jobId
    }
    expect(skillJob).toBeTruthy()
    await expect(assistant.applyProposal({ jobId: skillJob, draft: assistantDraft(flow, AssistantPurpose.EDIT) }, editorCaller))
      .rejects.toMatchObject({ code: Code.NotFound })
    await page.goto('/ai/skills/new')
    await page.getByRole('button', { name: 'Ask Flow Assistant' }).click()
    const skillPanel = page.getByRole('region', { name: 'Skill assistant' })
    const question = skillPanel.getByLabel('Ask about this skill')
    const send = skillPanel.getByRole('button', { name: 'Send' })
    await page.getByRole('button', { name: 'Add required tool' }).click()
    await page.getByLabel('Tool alias 1').fill('shipping_lookup')
    await page.getByLabel('Tool purpose 1').fill('editor-only-sentinel')
    await question.fill('Draft a shipping skill')
    expect(skillRequest).toBe('')
    await send.click()
    const apply = skillPanel.getByRole('button', { name: 'Apply' })
    await expect(apply).toBeVisible()
    expect(skillRequest).toContain('shipping_lookup')
    expect(skillRequest).not.toContain('editor-only-sentinel')
    expect(skillRequest).not.toContain('Assistant settings test')
    const skillName = page.getByLabel('Name', { exact: true })
    await expect(skillName).toHaveValue('')
    await apply.click()
    await expect(skillName).toHaveValue('shipping')
    await expect(page.getByLabel('Tool purpose 1')).toHaveValue('editor-only-sentinel')
    await skillPanel.getByRole('button', { name: 'Undo' }).click()
    await expect(skillName).toHaveValue('')
    await question.fill('Try again')
    await send.click()
    await expect(apply).toBeVisible()
    await skillName.fill('manual')
    await expect(apply).toHaveCount(0)
    await expect(skillPanel.getByRole('alert')).toContainText('draft changed')
    await page.getByRole('button', { name: 'Close Flow Assistant' }).click()
    await page.getByRole('button', { name: 'Upload skill' }).click()
    const upload = page.getByRole('dialog', { name: 'Upload skill' })
    await upload.getByLabel('Skill file').setInputFiles({
      name: 'SKILL.md', mimeType: 'text/markdown',
      buffer: Buffer.from('---\nname: routing\ndescription: Route mail\nmetadata: private-metadata\n---\nCheck the postal code.'),
    })
    const accept = upload.getByRole('button', { name: 'Open in editor' })
    page.once('dialog', dialog => dialog.dismiss())
    await accept.click()
    await expect(upload).toBeVisible()
    page.once('dialog', dialog => dialog.accept())
    await accept.click()
    await expect(skillName).toHaveValue('routing')
    await expect(page.getByLabel('Tool alias 1')).toHaveCount(0)
    await page.getByRole('button', { name: 'Ask Flow Assistant' }).click()
    await question.fill('Explain this upload')
    expect(explanationRequest).toBe('')
    await send.click()
    await expect(skillPanel).toContainText('Budget model reply')
    await expect(apply).toHaveCount(0)
    expect(explanationRequest).toContain('Check the postal code.')
    expect(explanationRequest).not.toContain('private-metadata')
    expect(explanationRequest).not.toContain('shipping_lookup')
    await page.getByRole('button', { name: 'Save draft', exact: true }).click()
    await expect(page).toHaveURL(/skills\/[0-9a-f-]{36}$/)
    await page.goto('/credentials?filter=private-query-sentinel')
    await expect(page.getByRole('heading', { name: 'Credentials', exact: true })).toBeVisible()
    await assistantButton.click()
    const panel = page.getByRole('dialog', { name: 'Flow assistant' })
    await expect(panel.getByText('User Guide · Credentials')).toBeVisible()
    await panel.getByRole('textbox').fill('How do I test a connection?')
    await panel.getByRole('button', { name: 'Ask assistant' }).click()
    await expect(panel.getByText('Check the tenant allowlist.')).toBeVisible()
    expect(guideRequest).toContain('Test a private plugin connection')
    expect(guideRequest).not.toContain('private-query-sentinel')
    expect(guideRequest).not.toContain('Assistant test provider')
    expect(guideRequest).not.toContain('date_formats')
    expect(guideRequest).not.toContain('flow_timezone')
    await expect(panel.getByRole('button', { name: 'Apply to draft' })).toHaveCount(0)
    await page.keyboard.press('Escape')
    await expect(panel).toBeHidden()
    const flowUrl = `/flows/${flow.id}`
    const sizes: number[] = []
    const methods = new Set<string>()
    page.on('request', request => {
      const method = /AssistantService\/(Chat|ApplyProposal)$/.exec(request.url())?.[1]
      if (method) {
        methods.add(method)
        sizes.push(request.postDataBuffer()?.length ?? 0)
      }
    })
    await page.goto(flowUrl)
    // The global assistant button can render before the editor registers its handler.
    await expect(page.getByRole('textbox', { name: 'Flow name' })).toHaveValue(flow.name)
    await expect(assistantButton).toHaveText('')
    await assistantButton.click()
    await expect(panel.getByText('Check the tenant allowlist.')).toHaveCount(0)
    expect(sizes).toEqual([])
    // Measure real gRPC messages for unsaved drafts exceeding the transport limit.
    dateReply = JSON.stringify({ answer: 'Edit', operations: [{ op: 'rename', name: 'Updated' }] })
    let reference: number[] | undefined
    for (const size of [-1, 1, 980000, 1048400]) {
      dateRequest = ''
      const local = create(FlowSchema, {
        id: flow.id, name: flow.name,
        nodes: Array.from({ length: 5 }, (_, i) => ({
          ...flow.nodes[0], id: i ? `n${i}` : 'start', type: i ? 'core.noop' : 'trigger.start',
          pinDataJson: size < 0 ? '' : JSON.stringify({ main: [{ marker: 'private-pin-499', data: 'a'.repeat(size) }] }),
        })),
        edges: Array.from({ length: 4 }, (_, i) => ({ from: 'start', to: `n${i + 1}` })),
      })
      const draft = assistantDraft(local, AssistantPurpose.EDIT)
      const chat = create(ChatRequestSchema, { draft, purpose: AssistantPurpose.EDIT, prompt: 'Rename' })
      let measured: number[] = []
      for await (const event of assistant.chat(chat, caller)) {
        if (event.status !== 'succeeded') continue
        const apply = create(ApplyProposalRequestSchema, { draft, jobId: event.jobId })
        const result = await assistant.applyProposal(apply, caller)
        expect(result.draft).toEqual(event.proposal)
        expect(result.pinMapping?.entries).toHaveLength(size < 0 ? 0 : 5)
        expect(result.pinMapping).toEqual(event.pinMapping)
        expect(dateRequest).toContain('Rename')
        expect(dateRequest).not.toContain('private-pin-499')
        measured = [
          toBinary(ChatRequestSchema, chat).length, toBinary(ChatResponseSchema, event).length,
          toBinary(ApplyProposalRequestSchema, apply).length, toBinary(ApplyProposalResponseSchema, result).length,
          Buffer.byteLength(dateRequest),
        ]
      }
      expect(measured).toHaveLength(5)
      if (process.env.PIN_BENCH) console.log({ size, measured })
      if (size > 0) {
        reference ??= measured
        expect(measured).toEqual(reference)
      }
    }
    // Oversized configuration fails before the worker calls the provider.
    dateRequest = ''
    const oversized = assistantDraft(flow, AssistantPurpose.EDIT)
    for (const node of oversized.nodes) node.configJson = JSON.stringify({ text: 'a'.repeat(100 * 1024) })
    const events = assistant.chat({ draft: oversized, purpose: AssistantPurpose.EDIT, prompt: 'Rename' }, caller)
    await expect(events[Symbol.asyncIterator]().next()).rejects.toMatchObject({
      code: Code.InvalidArgument, rawMessage: expect.stringContaining('node configurations'),
    })
    expect(dateRequest).toBe('')
    // Execution sharing is independent of the pinned editor draft.
    const runs = createClient(RunService, transport)
    const { runId } = await runs.startRun({
      flowId: flow.id, inputJson: '{"marker":"selected-run-499"}',
      draft: {
        nodes: [{ id: 'start', type: 'trigger.start' }, { id: 'next', type: 'core.noop' }],
        edges: [{ from: 'start', to: 'next' }],
      },
    }, caller)
    await expect.poll(async () => (await runs.getRun({ runId }, caller)).state?.run?.status).toBe('succeeded')
    for (const includeRunData of [true, false]) {
      await assistant.saveAssistantSettings({
        settings: { enabled: true, credentialId: credential.id, model: 'budget-model', includeRunData },
      }, caller)
      dateRequest = ''
      for await (const event of assistant.chat({
        draft: assistantDraft(flow, AssistantPurpose.EXPLAIN), purpose: AssistantPurpose.EXPLAIN,
        prompt: 'Explain the run', nodeId: 'next', runId,
      }, caller)) {
        expect(event.status).not.toBe('failed')
        expect(event.proposal).toBeUndefined()
      }
      expect(dateRequest).toContain('input_sample')
      expect(dateRequest.includes('selected-run-499')).toBe(includeRunData)
      expect(dateRequest).not.toContain('private-pin-499')
    }
    dateReply = ''
    await page.getByRole('dialog', { name: 'Flow assistant' }).getByRole('combobox').click()
    await page.getByRole('option', { name: 'Write an expression' }).click()
    await page.getByRole('textbox', { name: 'Message to assistant' }).fill('Help me write an expression')
    await page.getByRole('button', { name: 'Ask assistant' }).click()
    await expect(page.getByText('Budget model reply')).toBeVisible()
    async function askForDate(expression: string) {
      dateReply = JSON.stringify({ answer: 'Here is the date.', expression })
      await panel.getByRole('textbox', { name: 'Message to assistant' }).fill('Format the date in Berlin')
      await panel.getByRole('button', { name: 'Ask assistant' }).click()
    }
    for (const [expression, hint] of [
      ['$now.toFormat("yyyy-MM-dd")', 'Use formatDate'],
      ['formatDate($now, "%Q")', 'Unsupported date code %Q'],
      ['$now.formatDate("YYYY-MM-DD")', 'literal date tokens'],
      ['$json.created_at.toDateTimeString("Wrong/Zone")', 'IANA time zone'],
    ] as const) {
      await askForDate(expression)
      await expect(panel.getByRole('alert')).toContainText(hint)
      await expect(panel.getByRole('button', { name: 'Copy' })).toHaveCount(0)
    }
    expect(dateRequest).toContain('date_formats')
    expect(dateRequest).toContain('%Y-%m-%d')
    expect(dateRequest).toContain('%.6f')
    expect(dateRequest).toContain('toDateTimeString(date, timezone?)')
    expect(dateRequest).toContain('flow_timezone')
    expect(dateRequest).toContain('Asia/Tokyo')
    expect(dateRequest).toContain('$now.toIso()')
    await askForDate('$now')
    await expect(panel.getByText('Tenant default: Asia/Tokyo')).toBeVisible()
    await expect(panel.getByText(/\+09:00"$/)).toBeVisible()
    await askForDate('toDateString("2026-07-01T22:30:45Z")')
    await expect(panel.getByText('"2026-07-02"', { exact: true })).toBeVisible()
    await askForDate('$now.toDateTimeString("Europe/Berlin")')
    await expect(panel.getByRole('button', { name: 'Copy' })).toBeEnabled()
    await askForDate('today("Wrong/Zone")')
    await expect(panel.getByText(/expected an IANA time zone/)).toBeVisible()
    await expect(panel.getByRole('button', { name: 'Copy' })).toBeDisabled()
    await askForDate('formatDate($now, true ? "YYYY-MM-DD" : "%F")')
    await expect(panel.getByText(/literal date tokens/)).toBeVisible()
    await expect(panel.getByRole('button', { name: 'Copy' })).toBeDisabled()
    await askForDate('formatDate($now, $json.pattern)')
    await expect(panel.getByText(/No input sample. Result unverified/)).toBeVisible()
    await expect(panel.getByRole('button', { name: 'Copy' })).toBeDisabled()
    await askForDate('formatDate($now, "%d.%m.%Y", "Europe/Berlin")')
    await expect(panel.getByRole('button', { name: 'Copy' })).toBeEnabled()
    await panel.getByRole('button', { name: 'Format codes' }).click()
    await panel.getByLabel('Search format codes').fill('%:z')
    await expect(panel.getByText('UTC offset with colon', { exact: false })).toBeVisible()
    dateReply = JSON.stringify({ answer: 'Edit', operations: [
      { op: 'add_node', type: 'core.dateTime', id: 'format', after: 'start', config: { format: '%Q' } },
    ] })
    await panel.getByRole('combobox').click()
    await page.getByRole('option', { name: 'Build or edit a flow' }).click()
    await panel.getByRole('textbox', { name: 'Message to assistant' }).fill('Add a Date & Time node')
    await panel.getByRole('button', { name: 'Ask assistant' }).click()
    await expect(panel.getByRole('alert')).toContainText('Unsupported date code %Q')
    await expect(panel.getByRole('button', { name: 'Apply to draft' })).toHaveCount(0)
    const pinned = { ...flow, nodes: flow.nodes.map(node => ({
      ...node, pinDataJson: JSON.stringify({ main: [{ date: 'private-preview-sentinel' }] }),
    })) }
    let rejectedJob = ''
    for await (const event of assistant.chat({
      draft: pinned, purpose: AssistantPurpose.CONFIGURE, prompt: 'Configure formatting',
    }, caller)) {
      if (event.status === 'failed') {
        expect(event.message).toContain('Unsupported date code %Q')
        expect(event.proposal).toBeUndefined()
        rejectedJob = event.jobId
      }
    }
    expect(rejectedJob).not.toBe('')
    expect(dateRequest).toContain('date_formats')
    expect(dateRequest).not.toContain('private-preview-sentinel')
    await expect(assistant.applyProposal({ draft: pinned, jobId: rejectedJob }, caller))
      .rejects.toMatchObject({ code: Code.InvalidArgument, rawMessage: expect.stringContaining('Unsupported date code %Q') })
    // Older clients still send full drafts. Their responses must retain the items.
    dateReply = JSON.stringify({ answer: 'Edit', operations: [{ op: 'rename', name: 'Updated' }] })
    let legacyApplied = false
    for await (const event of assistant.chat({
      draft: pinned, purpose: AssistantPurpose.CONFIGURE, prompt: 'Rename',
    }, caller)) {
      if (event.status !== 'succeeded') continue
      const { draft } = await assistant.applyProposal({ draft: pinned, jobId: event.jobId }, caller)
      expect(draft).toEqual(event.proposal)
      expect(draft?.nodes[0]?.pinDataJson).toContain('private-preview-sentinel')
      expect(dateRequest).not.toContain('private-preview-sentinel')
      legacyApplied = true
    }
    expect(legacyApplied).toBe(true)
    dateReply = JSON.stringify({ answer: 'Edit', operations: [
      { op: 'add_node', type: 'core.dateTime', id: 'format', after: 'start', config: { format: '%d.%m.%Y', timezone: 'Europe/Berlin' } },
    ] })
    await panel.getByRole('textbox', { name: 'Message to assistant' }).fill('Use strftime instead')
    await panel.getByRole('button', { name: 'Ask assistant' }).click()
    await expect(panel.getByRole('button', { name: 'Apply to draft' })).toBeEnabled()
    await expect(page.locator('.rm-node').filter({ hasText: 'Date & Time' })).toHaveCount(0)
    await team.updateTenantProfile({ name: tenantName, timezone: 'UTC' }, caller)
    await panel.getByRole('button', { name: 'Apply to draft' }).click()
    await expect(panel.getByRole('alert')).toContainText('request a fresh proposal')
    await expect(page.locator('.rm-node').filter({ hasText: 'Date & Time' })).toHaveCount(0)
    await panel.getByRole('button', { name: 'Discard' }).click()
    dateReply = JSON.stringify({ answer: 'Edit', operations: [
      { op: 'set_node_id', node: 'start', id: 'source' },
      { op: 'add_node', type: 'core.set', after: 'source', id: 'target' },
      { op: 'set_node_name', node: 'target', name: 'Normalize orders' },
    ] })
    await panel.getByRole('textbox', { name: 'Message to assistant' }).fill('Add a step and rename the trigger')
    await panel.getByRole('button', { name: 'Ask assistant' }).click()
    await expect(panel.getByText('ID start → source')).toBeVisible()
    await panel.getByRole('button', { name: 'Apply to draft' }).click()
    await expect(panel).toBeHidden()
    expect(dateRequest).not.toContain('private-pin-499')
    expect(methods).toEqual(new Set(['Chat', 'ApplyProposal']))
    expect(sizes.every(size => size > 0 && size < 32 * 1024)).toBe(true)
    const target = page.locator('.rm-node').filter({ hasText: 'Normalize orders' })
    await expect(target).toHaveCount(1)
    const history = page.getByRole('group', { name: 'Canvas history' })
    await history.getByRole('button', { name: 'Undo' }).click()
    await expect(target).toHaveCount(0)
    await history.getByRole('button', { name: 'Redo' }).click()
    // Redo recenters the canvas. Wait for the restored tile to settle before clicking.
    await target.locator('.node-tile').dblclick()
    const input = page.getByRole('region', { name: 'Input', exact: true })
    await expect(input).toContainText('Pinned')
    await input.getByRole('button', { name: 'Show values' }).click()
    await expect(input).toContainText('private-pin-499')
    await page.keyboard.press('Escape')
    await history.getByRole('button', { name: 'Undo' }).click()
    dateReply = ''

    const system = createClient(SystemService, transport)
    const generate = { mode: ColorSchemeMode.LIGHT, prompt: 'Forest palette' }
    await expect(system.generateCustomColorScheme(generate, editorCaller)).rejects.toMatchObject({ code: Code.PermissionDenied })
    await page.goto('/admin/settings/appearance')
    await page.getByRole('button', { name: 'Generate with AI' }).click()
    const prompt = page.getByLabel('Palette description')
    await prompt.fill(generate.prompt)
    const submit = page.getByRole('button', { name: 'Generate', exact: true })
    await submit.click()
    await expect(page.getByLabel('Scheme name')).toHaveValue('Forest')
    await expect(page.getByText('WCAG AA contrast')).toBeVisible()
    await expect(page.locator('[data-scheme="draft"]')).toHaveCSS('--primary', '#006644')
    expect((await system.getAppearanceDefaults({})).customSchemes).toHaveLength(0)
    await prompt.fill('broken palette')
    await submit.click()
    await expect(page.getByText(/palette generation failed/)).toBeVisible()
    const primary = page.getByLabel('Primary accent', { exact: true })
    await expect(primary).toHaveValue('#006644')
    await primary.fill('#007755')
    await page.getByRole('button', { name: 'Save scheme' }).click()
    await expect(page.getByText('Forest', { exact: true })).toBeVisible()
    const [saved] = (await system.getAppearanceDefaults({})).customSchemes
    expect(saved?.tokens?.primary).toBe('#007755')
    const member = await browser.newPage({ baseURL, colorScheme: 'light' })
    await member.goto(flowUrl)
    await member.getByLabel('Email', { exact: true }).fill(editorEmail)
    await member.getByLabel('Password', { exact: true }).fill(account.password)
    await member.getByRole('button', { name: 'Sign in', exact: true }).click()
    await member.getByRole('button', { name: 'Account menu' }).click()
    await member.getByRole('menuitem', { name: 'Appearance', exact: true }).click()
    await member.getByRole('combobox', { name: 'Light scheme' }).click()
    await member.getByRole('option', { name: 'Forest', exact: true }).click()
    await member.getByRole('button', { name: 'Save changes', exact: true }).click()
    await member.reload()
    await expect(member.locator('.vue-flow').first()).toHaveCSS('--primary', '#007755')
    await member.close()
    await system.deleteCustomColorScheme({ id: saved?.id }, caller)

    await page.goto('/admin/settings/flow-assistant')
    await expect(toggle).toBeChecked()
    await toggle.click()
    await save.click()
    await expect(page.getByText('Flow assistant settings saved')).toBeVisible()
    await expect(system.generateCustomColorScheme(generate, caller)).rejects.toMatchObject({ code: Code.FailedPrecondition })
    const result = assistant.chat({ draft: flow, prompt: 'Help me edit this flow', purpose: AssistantPurpose.EDIT }, caller)
    await expect(result[Symbol.asyncIterator]().next()).rejects.toMatchObject({ code: Code.FailedPrecondition })
    await page.goto(flowUrl)
    await expect(page.getByRole('textbox', { name: 'Flow name' })).toHaveValue(flow.name)
    await expect(assistantButton).toHaveCount(0)

    await page.goto('/admin/settings/flow-assistant')
    await expect(page.getByRole('textbox', { name: 'Default model' })).toHaveValue('budget-model')
    await expect(page.getByRole('combobox', { name: 'AI provider credential' })).toHaveText('Assistant test provider')
    await toggle.click()
    await save.click()
    await expect(page.getByText('Flow assistant settings saved')).toBeVisible()
    await page.goto(flowUrl)
    await expect(assistantButton).toBeVisible()
  } finally {
    provider.close()
  }
})
