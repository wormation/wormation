import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'

import { flowClient } from '@/api/client'
import { problemAction, problemText, relativeTime } from '@/flow/health'
import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import {
  FlowHealthSchema, FlowHealthState, FlowProblemKind, FlowProblemSchema, ListFlowHealthResponseSchema,
  PublishedDependencyRelation, PublishedDependencyStatus, PublishedTriggerStatus,
} from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'

import FlowHealthView from './FlowHealthView.vue'

vi.mock('@/api/client', () => ({
  errorMessage: (error: Error) => error.message,
  flowClient: { listFlowHealth: vi.fn(), listPublishedFleet: vi.fn() },
  versionClient: {},
}))
enableAutoUnmount(afterEach)

const failed = [...Array<number>(23).fill(0), 2]
const failing = create(FlowHealthSchema, {
  id: 'orders', name: 'Import orders', version: 3n, active: true, state: FlowHealthState.FAILING,
  activity: { succeeded: Array<number>(24).fill(1), failed },
  problems: [{
    kind: FlowProblemKind.EXECUTIONS_FAILING, runId: 'run', nodeId: 'api', nodeName: 'Load orders', version: 3n,
    failures: 2, message: 'error 401', at: new Date().toISOString(),
  }],
})
const healthy = create(FlowHealthSchema, { id: 'crm', name: 'CRM sync', version: 1n, active: true, state: FlowHealthState.HEALTHY })

beforeEach(() => {
  vi.clearAllMocks()
  vi.mocked(flowClient.listFlowHealth).mockResolvedValue(create(ListFlowHealthResponseSchema, {
    flows: [failing, healthy], failing: 1, healthy: 1, activity: failing.activity,
  }))
})

async function show(path = '/flows/health') {
  const pinia = createPinia()
  useAuthStore(pinia).user = create(UserSchema, { tenantId: 'tenant', role: 'operator' })
  const empty = { render: () => null }
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/flows', name: 'flows', component: empty },
      { path: '/flows/health', name: 'flow-health', component: FlowHealthView },
      { path: '/flows/webhooks', name: 'flow-webhooks', component: empty },
      { path: '/flows/updates', name: 'flow-updates', component: empty },
      { path: '/flows/schedules', name: 'flow-schedules', component: empty },
      { path: '/flows/data-flow-map', name: 'data-flow-map', component: empty },
      { path: '/executions', name: 'executions', component: empty },
      { path: '/flows/:id', name: 'flow', component: empty },
    ],
  })
  await router.push(path)
  const view = mount(RouterView, { global: { plugins: [pinia, router] } })
  await flushPromises()
  return { view, router }
}

it('shows the cause and the way to it without expanding a flow', async () => {
  const { view, router } = await show()
  expect(view.findAll('h2').map(heading => heading.text())).toEqual(['Needs attention', 'Healthy'])
  expect(view.text()).toContain('The last 2 executions failed, most recently at “Load orders”.')
  expect(view.text()).toContain('error 401')
  expect(view.get('[role="status"]').text()).toBe('1 of 2 published flows needs attention')
  expect(view.text()).toContain('92.3% of executions succeeded in the last 24 hours')
  expect(view.find('a[href="/executions?flow=orders"]').text()).toBe('Show executions')
  expect(view.text()).toContain('2 of 26 failed in 24 h')
  expect(view.find('a[href="/flows/orders?run=run"]').text()).toBe('Open execution')
  expect(view.get('nav[aria-label="Flow overview"]').text()).toContain('Health (1)')
  expect(flowClient.listPublishedFleet).not.toHaveBeenCalled()

  await view.get('[aria-label="Filter by health"]').findAll('button')[1].trigger('click')
  await flushPromises()
  expect(router.currentRoute.value.query).toEqual({ state: 'attention' })
  expect(vi.mocked(flowClient.listFlowHealth).mock.lastCall?.[0]).toMatchObject({
    states: [FlowHealthState.FAILING, FlowHealthState.WARNING], offset: 0,
  })
})

it('keeps the last result when a refresh fails and reports a clean tenant', async () => {
  const { view } = await show()
  vi.mocked(flowClient.listFlowHealth).mockRejectedValue(new Error('offline'))
  await view.findAll('button').find(button => button.text() === 'Refresh')!.trigger('click')
  await flushPromises()
  expect(view.get('[role="alert"]').text()).toBe('offline')
  expect(view.text()).toContain('Import orders')

  vi.mocked(flowClient.listFlowHealth).mockResolvedValue(create(ListFlowHealthResponseSchema, { flows: [healthy], healthy: 1 }))
  expect((await show()).view.text()).toContain('No published flow needs attention.')
  vi.mocked(flowClient.listFlowHealth).mockResolvedValue(create(ListFlowHealthResponseSchema))
  expect((await show()).view.text()).toContain('No published flows. Publish a flow to check it here.')
  expect((await show('/flows/health?q=none')).view.text()).toContain('No published flows match these filters.')
})

it('describes problems and links to where they are fixed', () => {
  const older = create(FlowProblemSchema, { kind: FlowProblemKind.EXECUTIONS_FAILING, failures: 1, version: 2n, runId: 'run' })
  expect(problemText(failing, older)).toBe('The last execution failed. This was version 2. Version 3 has not finished an execution yet.')
  const recovered = create(FlowProblemSchema, { kind: FlowProblemKind.EXECUTIONS_RECOVERED })
  expect(problemText(failing, recovered)).toBe('2 executions failed in 24 h. The latest execution succeeded.')
  const trigger = create(FlowProblemSchema, {
    kind: FlowProblemKind.TRIGGER, nodeType: 'trigger.cron', nodeId: 'cron', nodeName: 'Hourly', triggerStatus: PublishedTriggerStatus.OVERDUE,
  })
  expect(problemText(failing, trigger)).toContain('Schedule trigger “Hourly” did not run on time.')
  expect(problemAction(failing, trigger)).toMatchObject({ label: 'Open trigger', to: { query: { focusNode: 'cron' } } })
  const target = create(FlowProblemSchema, {
    kind: FlowProblemKind.DEPENDENCY, relation: PublishedDependencyRelation.EXECUTE_FLOW, nodeId: 'call', targetId: 'child',
    targetName: 'Child', dependencyStatus: PublishedDependencyStatus.UNPUBLISHED,
  })
  expect(problemText(failing, target)).toBe('The flow “Child” called by “call” is not published.')
  expect(problemAction(failing, target)).toMatchObject({ label: 'Open target flow', to: { params: { id: 'child' } } })
  const missing = create(FlowProblemSchema, { ...target, targetName: '', dependencyStatus: PublishedDependencyStatus.MISSING })
  expect(problemAction(failing, missing)).toMatchObject({ label: 'Open node', to: { params: { id: 'orders' } } })
  const now = Date.parse('2026-01-02T00:00:00Z')
  expect(relativeTime('2026-01-01T21:30:00Z', now)).toBe('2 hours ago')
  expect(relativeTime('2026-01-02T00:05:00Z', now)).toBe('in 5 minutes')
})
