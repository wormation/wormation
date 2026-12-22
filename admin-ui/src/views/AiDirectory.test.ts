import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'
import { credentialClient as api } from '@/api/client'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import {
  GetAgentSkillHistoryResponseSchema,
  ListAgentSkillsResponseSchema,
  ListCredentialsResponseSchema,
  ListCredentialFlowsResponseSchema,
} from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'
import McpServersView from './McpServersView.vue'
import SkillsView from './SkillsView.vue'
import SkillView from './SkillView.vue'

vi.mock('@/api/client', () => ({
  credentialClient: {
    listAgentSkills: vi.fn(), getAgentSkillHistory: vi.fn(), listCredentials: vi.fn(),
    listCredentialFlows: vi.fn(), discoverMcpTools: vi.fn(),
  },
  errorMessage: () => 'Could not load list',
}))
enableAutoUnmount(afterEach)
const longName = 'order-service-'.repeat(10)
const server = {
  id: 'orders', type: 'mcpServer', name: longName, flowCount: 1n,
  publicMeta: { baseUrl: 'https://tools.example.test:443/private?token=hidden' },
}

beforeEach(() => {
  vi.resetAllMocks()
  sessionStorage.clear()
  vi.mocked(api.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, {
    credentials: [server, { id: 'other', name: 'Private credential', type: 'openAiApi' }],
  }))
  vi.mocked(api.listAgentSkills).mockResolvedValue(create(ListAgentSkillsResponseSchema))
})

async function open(path: string, role = 'editor') {
  const pinia = createPinia()
  const auth = useAuthStore(pinia)
  auth.user = create(UserSchema, { id: 'user', tenantId: 'tenant', role })
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/ai/skills', name: 'skills', component: SkillsView },
      { path: '/ai/skills/:id', name: 'skill-editor', component: SkillView, props: true },
      { path: '/ai/mcp-servers', name: 'mcp-servers', component: McpServersView },
      { path: '/flows/:id', name: 'flow', component: { render: () => null } },
      { path: '/:path(.*)', component: { render: () => null } },
    ],
  })
  await router.push(path)
  const view = mount(RouterView, { global: { plugins: [pinia, router], stubs: { CredentialEditor: true } } })
  await flushPromises()
  return { view, auth, router }
}

it('distinguishes a failed request, an empty skill list and an empty search', async () => {
  vi.mocked(api.listAgentSkills).mockRejectedValueOnce(new Error())
  const { view } = await open('/ai/skills')
  await view.get('[role=alert] button').trigger('click')
  await flushPromises()
  expect(view.get('[role=status]').text()).toContain('Create a skill')
  await view.get('input[type=search]').setValue('ticket')
  await flushPromises()
  expect(view.get('[role=status]').text()).toContain('No matching')
  await view.get('[role=status] button').trigger('click')
  await flushPromises()
  expect(view.get('[role=status]').text()).toContain('Create a skill')
})

it('keeps the name, icon and restore menu for archived skills', async () => {
  vi.mocked(api.listAgentSkills).mockResolvedValue(create(ListAgentSkillsResponseSchema, {
    skills: [{ id: 'one', name: longName, flows: 1 }, { id: 'two', name: 'second', latest: 3, changed: true }],
  }))
  const { view } = await open('/ai/skills?q=order&archived=1')
  expect(vi.mocked(api.listAgentSkills).mock.calls[0][0]).toMatchObject({ archived: true, search: 'order' })
  expect(view.findAll('tbody a svg[aria-hidden=true]')).toHaveLength(2)
  expect(view.get('tbody a').text()).toBe(longName)
  expect(view.text()).toContain('Draft')
  expect(view.text()).toContain('Unpublished changes')
  await view.get('[aria-label="Actions for skill second"]').trigger('keydown', { key: 'Enter' })
  await flushPromises()
  expect(document.querySelector('[role=menuitem]')?.textContent).toContain('Restore')
})

it('offers a safe list link for unavailable skills', async () => {
  vi.mocked(api.getAgentSkillHistory).mockResolvedValue(create(GetAgentSkillHistoryResponseSchema))
  const { view } = await open('/ai/skills/missing')
  expect(view.get('nav a').attributes('href')).toBe('/ai/skills')
  expect(view.get('[aria-current=page]').text()).toBe('Skill unavailable')
  expect(view.text()).not.toContain('Save draft')
})

it('restores a later page through the breadcrumb and stops after the originating row', async () => {
  vi.mocked(api.getAgentSkillHistory).mockResolvedValue(create(GetAgentSkillHistoryResponseSchema))
  vi.mocked(api.listAgentSkills).mockImplementation(async ({ offset }) =>
    create(ListAgentSkillsResponseSchema, {
      skills: [{ id: `skill-${offset}`, name: `ticket-${offset}` }], more: true,
    }))
  const { view, router } = await open('/ai/skills?q=ticket')
  await view.get('[data-slot=table-container] + button').trigger('click')
  await flushPromises()
  await view.get('[data-resource-id="skill-1"]').trigger('click')
  await flushPromises()
  expect(router.currentRoute.value.name).toBe('skill-editor')
  await view.get('nav a').trigger('click')
  await flushPromises()
  expect(view.get('[data-resource-id="skill-1"]').text()).toBe('ticket-1')
  expect(vi.mocked(api.listAgentSkills).mock.calls.map(([request]) => request.offset)).toEqual([0, 1, 0, 1])
})

it('filters by public host locally and keeps usage accessible without admin actions', async () => {
  vi.mocked(api.listCredentialFlows).mockResolvedValue(create(ListCredentialFlowsResponseSchema, {
    flows: [{ id: 'flow', name: 'My workflow' }],
  }))
  const { view } = await open('/ai/mcp-servers')
  expect(view.get('tbody a').text()).toBe(longName)
  expect(view.findAll('tbody a svg[aria-hidden=true]')).toHaveLength(1)
  expect(view.text()).not.toMatch(/hidden|Private credential|Add server/)
  expect(view.find('[aria-label^="Actions for server"]').exists()).toBe(false)
  const search = view.get('input[type=search]')
  await search.setValue('private')
  expect(view.text()).toContain('No matching')
  await search.setValue('TOOLS.example')
  await view.get('button[aria-expanded=false]').trigger('click')
  await flushPromises()
  expect(view.text()).toContain('My workflow')
  expect(api.listCredentials).toHaveBeenCalledTimes(1)
  expect(api.discoverMcpTools).not.toHaveBeenCalled()
})

it('provides admin actions and clears the previous tenant’s results and search', async () => {
  const { view, auth } = await open('/ai/mcp-servers', 'admin')
  expect(view.text()).toContain('Add server')
  await view.get('input[type=search]').setValue('order')
  await view.get('[aria-label^="Actions for server"]').trigger('keydown', { key: 'Enter' })
  await flushPromises()
  expect(Array.from(document.querySelectorAll('[role=menuitem]'), el => el.textContent?.trim())).toEqual(['Edit', 'Delete'])
  vi.mocked(api.listCredentials).mockResolvedValueOnce(create(ListCredentialsResponseSchema))
  auth.user = create(UserSchema, { id: 'user', tenantId: 'other', role: 'editor' })
  await flushPromises()
  expect(view.text()).not.toContain(longName)
  expect(view.get('[role=status]').text()).toContain('No MCP Server credentials')
})

it('rejects unavailable and non-MCP server IDs before discovery', async () => {
  const { view, router } = await open('/ai/mcp-servers?server=other')
  expect(view.get('[role=alert]').text()).toContain('Server unavailable')
  await router.push('/ai/mcp-servers?server=missing')
  expect(view.get('[role=alert] a').attributes('href')).toBe('/ai/mcp-servers')
  expect(api.discoverMcpTools).not.toHaveBeenCalled()
})
