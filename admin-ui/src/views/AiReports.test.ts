import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'
import { credentialClient as api } from '@/api/client'
import { parseUsd, usdInput } from '@/components/ai/reports'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import {
  GetAiOverviewResponseSchema,
  GetAiUsageResponseSchema,
  GetAiUsageDetailsResponseSchema,
  ListUsedModelsResponseSchema,
  ListCredentialsResponseSchema,
  ListAiModelReferencesResponseSchema,
} from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'
import AiOverviewView from './AiOverviewView.vue'
import UsedModelsView from './UsedModelsView.vue'
import AiUsageView from './AiUsageView.vue'

vi.mock('@/api/client', () => ({
  credentialClient: {
    getAiOverview: vi.fn(),
    listUsedModels: vi.fn(),
    listAiModelReferences: vi.fn(),
    getAiUsage: vi.fn(),
    getAiUsageDetails: vi.fn(),
    listCredentials: vi.fn(),
  },
  errorMessage: () => 'Report unavailable',
}))
enableAutoUnmount(afterEach)
const model = { provider: 'OpenAI', model: 'gpt-4', totals: { requests: 3n, priced: 2n, costMicros: '12345' } }
const activity = { rows: [model], totals: { requests: 4n }, count: 51 }
beforeEach(() => {
  vi.resetAllMocks()
  vi.mocked(api.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema))
  vi.mocked(api.getAiOverview).mockResolvedValue(
    create(GetAiOverviewResponseSchema, {
      warnings: 1,
      affectedFlows: 2,
      activity,
      budget: 10n,
      month: { inputTokens: '8', outputTokens: '5' },
    }),
  )
  vi.mocked(api.listUsedModels).mockResolvedValue(create(ListUsedModelsResponseSchema, { page: activity }))
  vi.mocked(api.getAiUsage).mockResolvedValue(
    create(GetAiUsageResponseSchema, {
      budget: 10n,
      months: [{ month: '2026-12', inputTokens: '8', outputTokens: '5', costMicros: '12345' }],
    }),
  )
})

async function open(path: string) {
  const pinia = createPinia()
  const auth = useAuthStore(pinia)
  auth.user = create(UserSchema, { role: 'editor', tenantId: 'one' })
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/ai', component: AiOverviewView },
      { path: '/ai/usage', component: AiUsageView },
      { path: '/ai/used-models', component: UsedModelsView },
      { path: '/flows/:id', name: 'flow', component: { render: () => null } },
      { path: '/:path(.*)', component: { render: () => null } },
    ],
  })
  await router.push(path)
  const view = mount(RouterView, { global: { plugins: [pinia, router] } })
  await flushPromises()
  return { view, router, auth }
}

it('shows five labeled icons, an exact current tab and monthly model shares', async () => {
  const { view, auth } = await open('/ai/')
  expect(view.findAll('nav svg[aria-hidden=true]')).toHaveLength(5)
  expect(view.get('nav [aria-current=page]').text()).toBe('Overview')
  expect(view.text()).toContain('3 tokens over budget')
  expect(view.text()).toContain('75.0%')
  expect(view.get('a[href*="lifecycle=warning"]').text()).toContain('Published flows affected: 2')
  vi.mocked(api.getAiOverview).mockRejectedValueOnce(new Error())
  auth.user = create(UserSchema, { role: 'editor', tenantId: 'two' })
  await flushPromises()
  expect(view.text()).not.toContain('gpt-4')
  expect(view.get('[role=alert]').text()).toContain('Report unavailable')
})

it('restores nested model references and opens only a matching draft with focusNode', async () => {
  vi.mocked(api.listAiModelReferences)
    .mockResolvedValueOnce(
      create(ListAiModelReferencesResponseSchema, {
        page: { rows: [{ ...model, credentialId: 'key', credentialName: 'Support' }] },
      }),
    )
    .mockResolvedValueOnce(
      create(ListAiModelReferencesResponseSchema, {
        page: {
          rows: [
            { flowId: 'inbox', flowName: 'Inbox', nodeId: 'answer', draft: true },
            { flowId: 'sales', flowName: 'Sales', nodeId: 'reply', published: 3n },
          ],
        },
      }),
    )
  const { view } = await open('/ai/used-models?expanded=OpenAI%2Fgpt-4&key=key&state=configured')
  expect(view.text()).toContain('$0.012345 (partial)')
  expect(view.get('a[href="/flows/inbox?focusNode=answer"]').text()).toBe('Open node')
  expect(view.get('a[href="/flows/sales"]').text()).toBe('Open flow')
  expect(view.text()).toContain('changed in draft')
  expect(view.text()).toContain('1–50 of 51')
})

it('keeps the filtered UTC days, pricing and shares independent of the monthly budget', async () => {
  const totals = { ...model.totals, inputTokens: '19', outputTokens: '4' }
  vi.mocked(api.getAiUsageDetails).mockImplementation(async ({ query }) =>
    create(GetAiUsageDetailsResponseSchema, {
      page: query?.groupBy === 'day'
        ? { rows: [{ day: '2026-12-01', totals }] }
        : { ...activity, totals: { ...totals, requests: 4n } },
    }),
  )
  const { view } = await open('/ai/usage?start=2026-11-30&end=2026-12-01&source=draft')
  expect(view.text()).toContain('13 tokens used')
  expect(view.text()).toContain('$0.012345 (partial)')
  expect(view.text()).toContain('75.0%')
  const days = view.findAll('details tbody tr')
  expect(days.map(day => day.findAll('td').map(cell => cell.text()))).toEqual([
    ['0', '0', '0', '0', '—', '—'], ['3', '19', '4', '23', '$0.012345 (partial)', 'Source unknown $0.012345'],
  ])
  expect(vi.mocked(api.getAiUsageDetails).mock.calls[1][0].query).toMatchObject({
    source: 'draft', groupBy: 'day', offset: 0, limit: 93,
  })
})

it('distinguishes reported and estimated amounts, known zero and unpriced requests', async () => {
  const totals = {
    requests: 4n, priced: 3n, reported: 2n, estimated: 1n, reportedMicros: '842', estimatedMicros: '158', costMicros: '1000',
  }
  vi.mocked(api.getAiUsageDetails).mockResolvedValue(create(GetAiUsageDetailsResponseSchema, {
    page: { count: 2, totals, rows: [
      { model: 'free', totals: { requests: 1n, priced: 1n, reported: 1n, costMicros: '0' } },
      { model: 'unknown', totals: { requests: 1n } },
    ] },
  }))
  const { view } = await open('/ai/usage')
  for (const label of ['Reported $0.000842', 'Estimated $0.000158', '$0.001000 (partial)', '75.0%', '3 priced · 1 unpriced',
    '$0.000333', 'Reported $0.000000', 'Unknown']) expect(view.text()).toContain(label)
})

it('round trips USD limits without converting the input to a floating point number', () => {
  for (const input of ['0', '100', '0.000001', '12.3', '9223372036854.775807']) {
    const micros = parseUsd(input)
    if (micros === undefined) throw new Error(input)
    expect(usdInput(micros)).toBe(input)
  }
  for (const input of ['', '-1', '1e3', '1.0000001', '9223372036854.775808']) expect(parseUsd(input)).toBeUndefined()
})

it('keeps tenant history and the budget visible when the detail query fails', async () => {
  vi.mocked(api.getAiUsageDetails).mockRejectedValue(new Error())
  const { view } = await open('/ai/usage?model=old')
  expect(view.text()).toContain('Report unavailable')
  expect(view.text()).toContain('13 tokens used')
  expect(view.text()).toContain('2026-12')
  expect(view.text()).not.toContain('Save budget')
})
