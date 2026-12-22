import { VueFlowProvider } from '@xyflow/vue'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { expect, it, vi } from 'vitest'
import { type Component, defineComponent, h } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'

import { provideAppAssistant } from '@/composables/useAppAssistant'
import FlowWorkspace from './FlowWorkspace.vue'

it('sets up the editor without reading state before it is declared', async () => {
  vi.stubGlobal('fetch', vi.fn(() => Promise.reject(new Error('offline'))))
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [{ path: '/:path(.*)*', component: { render: () => null } }],
  })
  const errors: unknown[] = []
  // Setup is what matters here, so the workspace renders nothing.
  const Workspace: Component = { ...(FlowWorkspace as Component), render: () => null }
  const wrapper = mount(defineComponent({
    setup: () => { provideAppAssistant() },
    render: () => h(VueFlowProvider, null, { default: () => h(Workspace, { id: 'flow' }) }),
  }), {
    global: {
      plugins: [createPinia(), router],
      config: { errorHandler: (error) => { errors.push(error) } },
    },
  })
  await flushPromises()
  expect(errors.filter((error) => error instanceof ReferenceError)).toEqual([])
  expect(wrapper.findComponent(Workspace).exists()).toBe(true)
  wrapper.unmount()
  vi.unstubAllGlobals()
})
