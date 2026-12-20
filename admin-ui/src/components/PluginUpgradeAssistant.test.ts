import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { afterEach, expect, it, vi } from 'vitest'
import { assistantClient, flowClient, pluginClient } from '@/api/client'
import { ChatResponseSchema } from '@/gen/wormation/v1/assistant_pb'
import {
  ApplyPluginUpgradeResponseSchema, GetFlowResponseSchema, ListNodeTypesResponseSchema,
  ListPluginUpgradeFlowsResponseSchema, ReviewPluginUpgradeResponseSchema,
} from '@/gen/wormation/v1/flow_pb'
import { GetServerInfoResponseSchema, InspectPluginRemovalResponseSchema, PluginVersionSchema } from '@/gen/wormation/v1/plugin_pb'
import PluginUpgradeAssistant from './PluginUpgradeAssistant.vue'
import PluginRemoval from './PluginRemoval.vue'

vi.mock('@/composables/useAppAssistant', async () => {
  const { ref } = await import('vue')
  return { useAppAssistant: () => ({ available: ref(true) }) }
})
vi.mock('@/api/client', () => ({
  flowClient: {
    listNodeTypes: vi.fn(), listPluginUpgradeFlows: vi.fn(), getFlow: vi.fn(),
    reviewPluginUpgrade: vi.fn(), applyPluginUpgrade: vi.fn(),
  },
  errorMessage: String,
  pluginClient: { getServerInfo: vi.fn(), inspectPluginRemoval: vi.fn(), deletePlugin: vi.fn() },
  assistantClient: { chat: vi.fn() },
}))

const source = create(PluginVersionSchema, { package: 'demo', version: '1.0.0', enabled: true,
  kinds: ['tenantpkg.demo.lookup@1.0.0:old'], digest: 'old', installation: 'source' })
const target = create(PluginVersionSchema, { package: 'demo', version: '2.0.0', enabled: true,
  kinds: ['tenantpkg.demo.lookup@2.0.0:new'], digest: 'new', installation: 'target' })
const installed = [source, target]
function click(name: string) {
  const button = Array.from(document.querySelectorAll('button')).find(b => b.textContent?.trim().startsWith(name))
  if (!button) throw new Error(`Missing ${name}`)
  button.click()
}
afterEach(() => vi.resetAllMocks())

it('retains the first save, reports a conflict and stops before submitting a third draft', async () => {
  const flows = ['one', 'two', 'three'].map(id => ({ id, name: id, draftVersion: 1n, draftNodes: 1n }))
  vi.mocked(flowClient.listPluginUpgradeFlows).mockResolvedValue(create(ListPluginUpgradeFlowsResponseSchema, {
    installation: source.installation, flows,
  }))
  vi.mocked(flowClient.listNodeTypes).mockResolvedValue(create(ListNodeTypesResponseSchema, {
    types: installed.map(p => ({ type: p.kinds[0] })),
  }))
  vi.mocked(flowClient.getFlow).mockImplementation(async ({ id }) => create(GetFlowResponseSchema, {
    flow: { id, draftVersion: 1n, nodes: [{ id: 'step', type: source.kinds[0] }] },
  }))
  vi.mocked(flowClient.reviewPluginUpgrade).mockResolvedValue(create(ReviewPluginUpgradeResponseSchema, {
    diagnostics: [{ nodeId: 'step', status: 'Ready' }], patch: [{ nodeId: 'step' }], review: 'review',
  }))
  let conflict: () => void = () => { throw new Error('Second save did not start') }
  vi.mocked(flowClient.applyPluginUpgrade)
    .mockResolvedValueOnce(create(ApplyPluginUpgradeResponseSchema, { draftVersion: 2n }))
    .mockImplementationOnce(() => new Promise((_, reject) => {
      conflict = () => reject(new ConnectError('stale', Code.FailedPrecondition))
    }))
  const view = mount(PluginUpgradeAssistant, { props: { source, installed }, global: { plugins: [createPinia()] } })
  try {
    await flushPromises()
    document.querySelectorAll<HTMLInputElement>('input[aria-label^="Select "]').forEach(box => box.click())
    await flushPromises()
    click('Prepare migrations')
    await flushPromises()
    click('Apply to selected drafts')
    await flushPromises()
    click('Stop after this draft')
    conflict()
    await flushPromises()
    expect(flowClient.applyPluginUpgrade).toHaveBeenCalledTimes(2)
    expect(document.body.textContent).toContain('one · Saved draft v2')
    expect(document.body.textContent).toContain('two · Conflict')
    expect(document.body.textContent).toContain('three · Skipped')
    expect(flowClient.listPluginUpgradeFlows).toHaveBeenCalledTimes(2)
  } finally { view.unmount() }
})

it('refreshes cold descriptors, masks opt-in suggestions and rechecks before enabling Apply', async () => {
  const flow = { id: 'one', name: 'Private draft', draftVersion: 1n, draftNodes: 1n }
  vi.mocked(flowClient.listPluginUpgradeFlows).mockResolvedValue(create(ListPluginUpgradeFlowsResponseSchema, {
    installation: source.installation, flows: [flow],
  }))
  vi.mocked(flowClient.listNodeTypes).mockResolvedValueOnce(create(ListNodeTypesResponseSchema))
    .mockResolvedValue(create(ListNodeTypesResponseSchema, {
      types: installed.map(p => ({ type: p.kinds[0], configSchemaJson: JSON.stringify({
        fields: [{ name: p === source ? 'customer' : 'account', type: 'text' }],
      }) })),
    }))
  vi.mocked(pluginClient.getServerInfo).mockResolvedValue(create(GetServerInfoResponseSchema))
  vi.mocked(flowClient.getFlow).mockResolvedValue(create(GetFlowResponseSchema, { flow: {
    ...flow, nodes: [{ id: 'step', type: source.kinds[0], configJson: '{"customer":"SENTINEL"}' }],
  } }))
  vi.mocked(flowClient.reviewPluginUpgrade).mockResolvedValueOnce(create(ReviewPluginUpgradeResponseSchema, {
    diagnostics: [{ nodeId: 'step', status: 'Needs input' }],
  })).mockResolvedValueOnce(create(ReviewPluginUpgradeResponseSchema, {
    diagnostics: [{ nodeId: 'step', status: 'Ready' }], patch: [{ nodeId: 'step' }], review: 'review',
  }))
  vi.mocked(assistantClient.chat).mockImplementation(async function* () {
    yield create(ChatResponseSchema, { expression: '[{"index":0,"from":"customer","to":"account"}]' })
  })
  const view = mount(PluginUpgradeAssistant, { props: { source, installed }, global: { plugins: [createPinia()] } })
  try {
    await flushPromises()
    document.querySelectorAll<HTMLInputElement>('input[type=checkbox]').forEach(box => box.click())
    await flushPromises()
    click('Prepare migrations')
    await flushPromises()
    expect(flowClient.listNodeTypes).toHaveBeenCalledTimes(2)
    expect(document.body.textContent).toContain('customer: ••• → account: •••')
    expect(document.body.textContent).not.toContain('SENTINEL')
    expect(document.body.textContent).toContain('0 of 1 drafts ready')
    click('Accept move')
    await flushPromises()
    expect(document.body.textContent).toContain('1 of 1 drafts ready')
    expect(flowClient.reviewPluginUpgrade).toHaveBeenCalledTimes(2)
    expect(flowClient.applyPluginUpgrade).not.toHaveBeenCalled()
  } finally { view.unmount() }
})

it('keeps force removal out of the assistant even when only drafts remain', async () => {
  vi.mocked(pluginClient.inspectPluginRemoval).mockResolvedValue(create(InspectPluginRemovalResponseSchema, {
    installation: source.installation, draftNodes: 1n,
  }))
  const view = mount(PluginRemoval, { props: { plugin: source, installed, installation: source.installation, unusedOnly: true } })
  try {
    await flushPromises()
    expect(document.body.textContent).toContain('1 draft node')
    expect(document.body.textContent).not.toContain('Force remove')
    expect(document.body.textContent).not.toContain('Remove unused version')
    expect(pluginClient.deletePlugin).not.toHaveBeenCalled()
  } finally { view.unmount() }
})
