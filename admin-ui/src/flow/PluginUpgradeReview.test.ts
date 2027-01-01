import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { afterEach, expect, it, vi } from 'vitest'
import { credentialClient, flowClient, pluginClient } from '@/api/client'
import CredentialEditor from '@/components/CredentialEditor.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { CredentialSchema, ListCredentialsResponseSchema } from '@/gen/wormation/v1/credential_pb'
import {
  FlowSchema, ListNodeTypesResponseSchema, ReviewPluginUpgradeResponseSchema, type Flow,
} from '@/gen/wormation/v1/flow_pb'
import { ListPluginCredentialsResponseSchema, ReviewPluginCredentialsResponseSchema } from '@/gen/wormation/v1/plugin_pb'
import PluginUpgradeReview from './PluginUpgradeReview.vue'
import { parseConfig } from './convert'

const auth = vi.hoisted(() => ({ administrator: false }))
vi.mock('@/stores/auth', () => ({ useAuthStore: () => auth }))
vi.mock('@/api/client', () => ({
  flowClient: { listNodeTypes: vi.fn(), reviewPluginUpgrade: vi.fn() },
  pluginClient: { listPluginCredentials: vi.fn(), reviewPluginCredentials: vi.fn() },
  credentialClient: { listCredentials: vi.fn() }, errorMessage: String,
}))
enableAutoUnmount(afterEach)
afterEach(() => {
  auth.administrator = false
  vi.resetAllMocks()
})

const source = 'tenantpkg.google-calendar.calendar.events@0.2.0:old'
const target = 'tenantpkg.google-calendar.calendar.events@0.3.0:new'
const createEvent = {
  operation: 'create', start: '{{ $json.start }}', end: '{{ $json.end }}',
  summary: '{{ $json.title }}', $expressions: { location: '{{ $json.place }}' },
}

async function openReview(second = 'old') {
  const draft = create(FlowSchema, { id: 'draft', nodes: [
    { id: 'bestand', type: source, configJson: JSON.stringify({ operation: 'list', credential: 'old' }) },
    { id: 'eintragen', type: source, configJson: JSON.stringify({ ...createEvent, credential: second }) },
  ] })
  const candidates = draft.nodes.map(({ id }) => ({
    nodeId: id, source, target, package: 'google-calendar', version: '0.2.0', targetVersion: '0.3.0',
    enabled: true, recommended: true, origin: 'Unknown', targetOrigin: 'Unknown',
  }))
  vi.mocked(flowClient.listNodeTypes).mockResolvedValue(create(ListNodeTypesResponseSchema, {
    types: [{ type: target, credentials: [{ field: 'credential', types: ['plugin:new'], required: true }] }],
  }))
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, {
    credentials: [
      { id: 'old', name: 'Previous account', type: 'plugin:old', linkedPluginTypes: ['plugin:old'] },
      { id: 'new', name: 'Work account', type: 'plugin:new', linkedPluginTypes: ['plugin:new'] },
    ],
  }))
  let review = 'valid'
  vi.mocked(flowClient.reviewPluginUpgrade).mockImplementation(async ({ selection = [] }) => {
    const diagnostics = selection.map(({ nodeId, configJson }) => {
      const ready = parseConfig(configJson ?? '').credential === 'new'
      return { nodeId, status: ready ? 'Ready' : 'Blocked', changes: ['Added: confirmDelete'],
        reasons: ready ? [] : ['Reselect credentials or approve reuse in Manage capabilities'] }
    })
    const valid = selection.length && diagnostics.every(d => d.status === 'Ready')
    return create(ReviewPluginUpgradeResponseSchema, {
      candidates, diagnostics, review: valid ? review : '', patch: valid ? selection : [],
    })
  })
  const apply = vi.fn<(result: Flow) => boolean>().mockReturnValue(true)
  const view = mount(PluginUpgradeReview, {
    props: { draft: () => draft, initial: {}, blocked: false, assistant: false, apply },
    global: { plugins: [createPinia()], stubs: { SheetContent: { template: '<div><slot /></div>' },
      Sheet: { template: '<div><slot /></div>' }, SheetHeader: { template: '<div><slot /></div>' },
      SheetTitle: true, SheetDescription: true, CredentialEditor: true, SimpleSelect: true } },
  })
  await flushPromises()
  for (const box of view.findAll('input[type="checkbox"]')) await box.setValue(true)
  await flushPromises()
  function button(label: string) {
    const result = view.findAll('button').find(b => b.text().startsWith(label))
    if (!result) throw new Error(`Missing ${label}`)
    return result
  }
  async function click(label: string) {
    await button(label).trigger('click')
    await flushPromises()
  }
  async function pick() {
    const picker = view.getComponent(SimpleSelect)
    expect(picker.props('options')).toEqual([{ label: 'Work account', value: 'new' }])
    picker.vm.$emit('update:modelValue', 'new')
    await flushPromises()
  }
  return { view, draft, apply, click, button, pick, expire: () => { review = 'changed' } }
}

it('reviews one explicit replacement across two matching nodes and keeps expressions intact', async () => {
  const { view, draft, apply, click, button, pick } = await openReview()
  await click('Review selection')
  expect(credentialClient.listCredentials).toHaveBeenCalledTimes(1)
  expect(pluginClient.listPluginCredentials).not.toHaveBeenCalled()
  expect(view.text()).toContain('Previously Previous account')
  expect(view.text()).not.toContain('Unknown → Unknown')
  expect(view.text().match(/Added: confirmDelete/g)).toHaveLength(1)
  expect(button('Apply to draft').attributes('disabled')).toBeDefined()
  await pick()
  expect(view.text()).toContain('1 of 2')
  expect(button('Apply to draft').attributes('disabled')).toBeDefined()
  await click('Use this connection for eintragen')
  expect(view.text()).toContain('2 of 2')
  expect(apply).not.toHaveBeenCalled()
  await click('Apply to draft')
  expect(apply).toHaveBeenCalledTimes(1)
  expect(apply.mock.calls[0]?.[0].nodes.map(n => [n.type, parseConfig(n.configJson)])).toEqual([
    [target, { operation: 'list', credential: 'new' }], [target, { ...createEvent, credential: 'new' }],
  ])
  expect(draft.nodes.every(n => n.type === source)).toBe(true)
})

it('explains incompatible accounts to administrators and keeps replacement available if a refresh fails', async () => {
  auth.administrator = true
  const links = vi.mocked(pluginClient.listPluginCredentials)
    .mockResolvedValueOnce(create(ListPluginCredentialsResponseSchema, { installation: 'target', next: 'cursor' }))
    .mockResolvedValueOnce(create(ListPluginCredentialsResponseSchema, {
      installation: 'target', candidates: [{ id: 'old', reason: 'Different signing identity' }],
    }))
    .mockRejectedValueOnce(new Error('Unavailable'))
  const { view, click, pick } = await openReview()
  await click('Review selection')
  expect(links).toHaveBeenCalledTimes(2)
  expect(links.mock.lastCall?.[0]).toEqual({ package: 'google-calendar', version: '0.3.0', after: 'cursor' })
  expect(view.text()).toContain('Cannot reuse this account: Different signing identity')
  expect(view.text()).not.toContain('or approve reuse')
  await click('Refresh connections')
  expect(view.text()).not.toContain('Different signing identity')
  expect(view.text()).toContain('Reselect credentials')
  await pick()
  expect(view.text()).toContain('1 of 2')
})

it('offers creation when the target has no accounts and shares the new option across pickers', async () => {
  auth.administrator = true
  vi.mocked(pluginClient.listPluginCredentials).mockResolvedValue(create(ListPluginCredentialsResponseSchema))
  vi.mocked(credentialClient.listCredentials).mockResolvedValueOnce(create(ListCredentialsResponseSchema))
  const { view, click } = await openReview()
  expect(view.text()).toContain('No matching accounts yet')
  await view.get('[aria-label="Create credential"]').trigger('click')
  const editor = view.getComponent(CredentialEditor)
  expect(editor.props('open')).toBe(true)
  expect(editor.props('allowedTypes')).toEqual(['plugin:new'])
  editor.vm.$emit('saved', create(CredentialSchema, {
    id: 'new', name: 'New account', type: 'plugin:new', linkedPluginTypes: ['plugin:new'],
  }))
  await flushPromises()
  expect(view.text()).not.toContain('No matching accounts yet')
  expect(view.text()).toContain('1 of 2')
  await click('Use this connection for eintragen')
  expect(view.text()).toContain('2 of 2')
  expect(credentialClient.listCredentials).toHaveBeenCalledTimes(1)
})

it('leaves a different account alone and rechecks just the ready node before applying', async () => {
  const { view, apply, click, pick, draft } = await openReview('another')
  await pick()
  expect(view.text()).not.toContain('Use this connection for')
  await click('Review ready nodes only')
  expect(vi.mocked(flowClient.reviewPluginUpgrade).mock.lastCall?.[0].selection?.map(n => n.nodeId)).toEqual(['bestand'])
  expect(apply).not.toHaveBeenCalled()
  await click('Apply to draft')
  expect(apply.mock.calls[0]?.[0].nodes[1]).toEqual(draft.nodes[1])
})

it('refreshes available links without changing the saved account or other manual edits', async () => {
  const { view, click, draft } = await openReview()
  const text = view.get('textarea')
  const original = JSON.stringify({ operation: 'list', credential: 'old', calendarId: 'primary' })
  await text.setValue(original)
  vi.mocked(credentialClient.listCredentials).mockResolvedValueOnce(create(ListCredentialsResponseSchema, {
    credentials: [{ id: 'old', name: 'Previous account', type: 'plugin:old', linkedPluginTypes: ['plugin:old', 'plugin:new'] }],
  }))
  await click('Refresh connections')
  expect(credentialClient.listCredentials).toHaveBeenCalledTimes(2)
  for (const picker of view.findAllComponents(SimpleSelect)) {
    expect(picker.props('modelValue')).toBe('old')
    expect(picker.props('options')).toEqual([{ label: 'Previous account', value: 'old' }])
  }
  expect(vi.mocked(flowClient.reviewPluginUpgrade).mock.lastCall?.[0].selection?.[0]?.configJson).toBe(original)
  expect(draft.nodes[0]?.configJson).not.toContain('primary')
})

it('preserves invalid manual edits, invalidates the preview and rejects a changed review', async () => {
  const { view, apply, click, pick, button, expire } = await openReview()
  const text = view.findAll('textarea')[1]
  if (!text) throw new Error('Missing second configuration')
  await text.setValue('{')
  await pick()
  expect(text.element.value).toBe('{')
  expect(view.text()).not.toContain('Use this connection for')
  expect(button('Review selection').attributes('disabled')).toBeDefined()
  await text.setValue(JSON.stringify({ ...createEvent, credential: 'new' }))
  await click('Review selection')
  expect(button('Apply to draft').attributes('disabled')).toBeUndefined()
  await text.setValue(JSON.stringify({ ...createEvent, credential: 'new', summary: 'changed' }))
  expect(button('Apply to draft').attributes('disabled')).toBeDefined()
  await click('Review selection')
  expire()
  await click('Apply to draft')
  expect(view.text()).toContain('Review changed')
  expect(apply).not.toHaveBeenCalled()
})

const expansion = {
  id: 'old', name: 'Previous account', revision: 'r1', targetType: 'plugin:new', sourceVersion: '0.2.0', targetVersion: '0.3.0',
  routes: { id: 'review', access: 'edit', accessLabel: 'Read and write', added: [{ method: 'DELETE', path: '/calendar/v3/calendars' }] },
}

it('grants one reviewed account for both nodes and keeps the connection and expressions', async () => {
  auth.administrator = true
  vi.mocked(pluginClient.listPluginCredentials).mockResolvedValue(create(ListPluginCredentialsResponseSchema, {
    installation: 'target', candidates: [expansion],
  }))
  const grant = vi.mocked(pluginClient.reviewPluginCredentials)
    .mockRejectedValueOnce(new Error('credential changed; reload capabilities'))
    .mockResolvedValue(create(ReviewPluginCredentialsResponseSchema))
  const { view, click, button, apply } = await openReview()
  const before = view.findAll('textarea').map(t => t.element.value)
  const panel = view.get('[aria-label="Reuse Previous account"]')
  expect(panel.text()).toContain('Used by bestand, eintragen')
  async function accept() {
    await click('Review reuse')
    expect(button('Grant access').attributes('disabled')).toBeDefined()
    // Selecting the account, the added routes and the unsigned plugin are separate decisions.
    for (const label of ['Previous account', 'Allow this additional HTTP access', 'I trust this unsigned version']) {
      const box = view.get('[aria-label="Reuse Previous account"]').findAll('label').find(l => l.text().startsWith(label))
      if (!box) throw new Error(`Missing ${label}`)
      expect(button('Grant access').attributes('disabled')).toBeDefined()
      await box.get('input').setValue(true)
    }
    expect(button('Grant access').attributes('disabled')).toBeUndefined()
  }
  await accept()
  expect(view.text()).toContain('DELETE /calendar/v3/calendars and every path below it')
  await click('Grant access')
  expect(view.text()).toContain('credential changed')
  // The refreshed review starts closed and unchecked.
  expect(view.text()).not.toContain('Grant access')
  await accept()
  vi.mocked(credentialClient.listCredentials).mockResolvedValueOnce(create(ListCredentialsResponseSchema, {
    credentials: [{ id: 'old', name: 'Previous account', type: 'plugin:old', linkedPluginTypes: ['plugin:old', 'plugin:new'] }],
  }))
  const move = view.get('[aria-label="Reuse Previous account"]').findAll('label').find(l => l.text().startsWith('Also move'))
  if (!move) throw new Error('Missing move option')
  expect(move.get<HTMLInputElement>('input').element.checked).toBe(false)
  await move.get('input').setValue(true)
  await click('Grant access')
  expect(grant.mock.lastCall?.[0]).toEqual({
    installation: 'target', acknowledgeUnsigned: true,
    changes: [{ id: 'old', targetType: 'plugin:new', revision: 'r1', grant: true, routeReview: 'review', moveHere: true }],
  })
  expect(view.find('[aria-label="Reuse Previous account"]').exists()).toBe(false)
  expect(view.findAll('textarea').map(t => t.element.value)).toEqual(before)
  expect(vi.mocked(flowClient.reviewPluginUpgrade).mock.lastCall?.[0].selection).toHaveLength(2)
  expect(apply).not.toHaveBeenCalled()
})

it('tells editors whom to ask and never offers them a grant', async () => {
  const { view } = await openReview()
  expect(view.text()).toContain('To keep Previous account for bestand, eintragen, ask an administrator')
  expect(view.text()).not.toContain('Review reuse')
  expect(pluginClient.listPluginCredentials).not.toHaveBeenCalled()
})
