import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'

import { flowClient } from '@/api/client'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import {
  ListWebhookEndpointsResponseSchema, WebhookAuthentication, WebhookEndpointSchema, WebhookProtection, WebhookProtectionReason,
} from '@/gen/wormation/v1/flow_pb'
import { webhookAllowlistChanged, webhookAuthentication, webhookAuthenticationChanged, webhookCurl, webhookPath, webhookUrl } from '@/flow/webhooks'
import { useAuthStore } from '@/stores/auth'

import FlowWebhooksView from './FlowWebhooksView.vue'

vi.mock('@/api/client', () => ({
  errorMessage: (error: Error) => error.message,
  flowClient: { listWebhookEndpoints: vi.fn() },
}))
enableAutoUnmount(afterEach)

const open = create(WebhookEndpointSchema, {
  flowId: 'orders', flowName: 'Import orders', nodeId: 'web', url: '/webhook/acme/orders', methods: ['POST'],
  protection: WebhookProtection.OPEN, authentication: WebhookAuthentication.NONE,
})
const secured = create(WebhookEndpointSchema, {
  flowId: 'crm', flowName: 'CRM sync', nodeId: 'web', url: 'https://hooks.example/webhook/acme/crm', methods: ['GET', 'POST'],
  protection: WebhookProtection.PROTECTED, authentication: WebhookAuthentication.BEARER, secretManager: true,
  reason: WebhookProtectionReason.SECRET_CHECK_FAILED, credentialId: 'key', credentialName: 'CRM key',
})

beforeEach(() => {
  vi.clearAllMocks()
  vi.mocked(flowClient.listWebhookEndpoints).mockResolvedValue(create(ListWebhookEndpointsResponseSchema, {
    endpoints: [open, secured], openCount: 1, nextCursor: 'second',
  }))
})

async function show(path = '/flows/webhooks', role = 'viewer') {
  const pinia = createPinia()
  useAuthStore(pinia).user = create(UserSchema, { tenantId: 'tenant', role })
  const empty = { render: () => null }
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/flows', name: 'flows', component: empty },
      { path: '/flows/health', name: 'flow-health', component: empty },
      { path: '/flows/schedules', name: 'flow-schedules', component: empty },
      { path: '/flows/data-flow-map', name: 'data-flow-map', component: empty },
      { path: '/flows/webhooks', name: 'flow-webhooks', component: FlowWebhooksView },
      { path: '/flows/updates', name: 'flow-updates', component: empty },
      { path: '/executions', name: 'executions', component: empty },
      { path: '/flows/:id', name: 'flow', component: empty },
      { path: '/credentials', name: 'credentials', component: empty },
    ],
  })
  await router.push(path)
  const view = mount(RouterView, { global: { plugins: [pinia, router] } })
  await flushPromises()
  return { view, router }
}

it('names each protection state and links the trigger and credential', async () => {
  const { view, router } = await show()
  expect(view.text()).toContain('1 webhook is open to everyone')
  expect(view.findAll('h2').map(heading => heading.text())).toEqual(['Open', 'Protected'])
  expect(view.get('code').text()).toBe('/webhook/acme/orders')
  expect(view.get('code').attributes('title')).toBe(`${window.location.origin}/webhook/acme/orders`)
  expect(view.find('a[href="/flows/orders?focusNode=web"]').exists()).toBe(true)
  expect(view.find('a[href="/credentials?credential=key"]').text()).toBe('CRM key')
  expect(view.text()).toContain('Bearer token · Secret manager')
  expect(view.text()).toContain('Last secret check failed. The secret manager did not return the secret.')
  const tabs = view.get('nav[aria-label="Flow overview"]').findAll('a')
  expect(tabs.map(tab => tab.text())).toEqual(['Webhooks (1 open)', 'Schedules', 'Node updates', 'Data Flow Map'])

  await view.findAll('button').find(button => button.text() === 'Show open')!.trigger('click')
  await flushPromises()
  expect(router.currentRoute.value.query).toEqual({ protection: 'open' })
  expect(vi.mocked(flowClient.listWebhookEndpoints).mock.lastCall?.[0]).toMatchObject({ protection: WebhookProtection.OPEN, cursor: '' })
  await view.findAll('button').find(button => button.text() === 'Next')!.trigger('click')
  await flushPromises()
  expect(vi.mocked(flowClient.listWebhookEndpoints).mock.lastCall?.[0]).toMatchObject({ protection: WebhookProtection.OPEN, cursor: 'second' })
})

it('separates an empty tenant, empty results and failures', async () => {
  vi.mocked(flowClient.listWebhookEndpoints).mockResolvedValue(create(ListWebhookEndpointsResponseSchema))
  expect((await show()).view.text()).toContain('No live webhooks.')
  const { view } = await show('/flows/webhooks?q=missing', 'operator')
  expect(view.text()).toContain('No webhooks match these filters.')
  expect(view.get('nav[aria-label="Flow overview"]').findAll('a')).toHaveLength(5)
  vi.mocked(flowClient.listWebhookEndpoints).mockRejectedValue(new Error('offline'))
  expect((await show()).view.get('[role="alert"]').text()).toBe('offline')
})

it('compares the draft with the published authentication', () => {
  expect(webhookUrl(secured)).toBe('https://hooks.example/webhook/acme/crm')
  expect(webhookAuthentication(open)).toBe('No authentication')
  expect(webhookAuthenticationChanged(open, {})).toBe(false)
  expect(webhookAuthenticationChanged(open, { auth: 'credential', credential: 'key' })).toBe(true)
  expect(webhookAuthenticationChanged(secured, { auth: 'credential', credential: 'key' })).toBe(false)
  expect(webhookAuthenticationChanged(secured, { auth: 'credential', credential: 'other' })).toBe(true)
  expect(webhookAuthenticationChanged(secured, { auth: 'none' })).toBe(true)
})

it('shows which IP addresses may call each webhook', async () => {
  const few = create(WebhookEndpointSchema, {
    ...open, nodeId: 'few', protection: WebhookProtection.PROTECTED, allowedIps: ['203.0.113.10', '2001:db8::/48'],
  })
  const many = create(WebhookEndpointSchema, {
    ...secured, nodeId: 'many', allowedIps: Array.from({ length: 6 }, (_, index) => `10.0.0.${index}`),
  })
  vi.mocked(flowClient.listWebhookEndpoints).mockResolvedValue(create(ListWebhookEndpointsResponseSchema, { endpoints: [open, few, many] }))
  const { view } = await show('/flows/webhooks', 'operator')
  const rows = view.findAll('section li')
  const line = (index: number) => rows[index].text().replace(/\s+/g, ' ')
  expect(line(0)).toContain('From any IP address')
  expect(line(1)).toMatch(/From ?203\.0\.113\.10 ?2001:db8::\/48/)
  expect(line(1)).toContain('IP allowlist')
  expect(line(1)).not.toContain('No authentication')
  expect(line(2)).toContain('and 3 more')
  expect(line(2)).toContain('Bearer token · IP allowlist')
  const toggle = rows[2].get('button[aria-expanded]')
  await toggle.trigger('click')
  expect(toggle.attributes('aria-expanded')).toBe('true')
  expect(rows[2].findAll('li')).toHaveLength(6)
  expect(rows[2].text()).toContain('Run it from an allowed IP address.')
  expect(rows[2].find('a[href="/executions?flow=crm"]').exists()).toBe(true)

  expect(webhookAuthenticationChanged(few, {})).toBe(false)
  expect(webhookAllowlistChanged(few, { allowedIps: '2001:DB8::/48\n 203.0.113.10,' })).toBe(false)
  expect(webhookAllowlistChanged(few, { allowedIps: ['203.0.113.10'] })).toBe(true)
  expect(webhookAllowlistChanged(few, {})).toBe(true)
  expect(webhookAllowlistChanged(open, { allowedIps: '' })).toBe(false)
})

it('offers a command only when a hand-written call can pass', () => {
  expect(webhookCurl(open)).toBe(
    `curl -X POST '${window.location.origin}/webhook/acme/orders' \\\n  -H "Content-Type: application/json" \\\n  -d '{}'`,
  )
  expect(webhookCurl(secured)).toContain('-H "Authorization: Bearer $WEBHOOK_TOKEN"')
  expect(webhookCurl(create(WebhookEndpointSchema, { ...open, methods: ['GET'] })))
    .toBe(`curl -X GET '${window.location.origin}/webhook/acme/orders'`)
  expect(webhookCurl(create(WebhookEndpointSchema, { ...open, authentication: WebhookAuthentication.GITHUB_SIGNATURE }))).toBeUndefined()
  expect(webhookCurl(create(WebhookEndpointSchema, { ...secured, protection: WebhookProtection.UNAVAILABLE }))).toBeUndefined()
  expect(webhookPath({ url: '/webhook/acme/orders/new' })).toEqual({ prefix: '/webhook/acme/', path: 'orders/new' })
  expect(webhookPath({ url: 'https://x.example/hooks/id' })).toEqual({ prefix: '/hooks/', path: 'id' })
})
