import { create } from '@bufbuild/protobuf'
import { mount, flushPromises } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { describe, expect, it, vi } from 'vitest'

import { UserSchema } from '@/gen/wormation/v1/auth_pb'
import { router } from '@/router'
import { useAuthStore } from '@/stores/auth'

vi.mock('@/api/client', () => ({
  errorMessage: (e: unknown) => String(e),
  dashboardClient: {
    getDashboard: vi.fn().mockResolvedValue({
      dashboard: {
        id: 'd1',
        name: 'Test',
        description: '',
        revision: 1,
        definitionJson: JSON.stringify({
          version: 1,
          default_range: { kind: 'last_7d' },
          panels: [],
        }),
        createdAt: '',
        updatedAt: '',
        databasePanelsRedacted: false,
      },
    }),
    saveDashboard: vi.fn(),
    queryPanel: vi.fn(),
    previewPanel: vi.fn().mockResolvedValue({ outcome: { status: 3, errorMessage: 'Select a table' } }),
    getDashboardQueryResult: vi.fn(),
  },
  tableClient: {
    listTables: vi.fn().mockResolvedValue({ tables: [{ id: 't1', name: 'Orders' }] }),
    getTable: vi.fn().mockResolvedValue({ schema: { columns: [] } }),
  },
  credentialClient: {
    listCredentials: vi.fn().mockResolvedValue({ credentials: [] }),
  },
}))

import DashboardView from './DashboardView.vue'

describe('DashboardView', () => {
  it('opens the panel editor without crashing when clicking Add panel', async () => {
    setActivePinia(createPinia())
    const auth = useAuthStore()
    auth.user = create(UserSchema, { role: 'editor', tenantId: 't' })
    await router.push('/dashboards/d1')
    const wrapper = mount(DashboardView, {
      props: { id: 'd1' },
      global: { plugins: [router] },
    })
    await flushPromises()
    const addBtn = wrapper.findAll('button').find((b) => b.text().includes('Bar chart'))
    expect(addBtn).toBeTruthy()
    await addBtn!.trigger('click')
    await flushPromises()
    expect(document.body.textContent).toContain('Edit panel')
    // Switch chart types to ensure SimpleSelect options never crash on mount/update.
    for (const label of ['Line', 'Pie', 'Table', 'Bar']) {
      const btn = [...document.body.querySelectorAll('button')].find((b) => b.textContent?.trim() === label)
      expect(btn, label).toBeTruthy()
      btn!.click()
      await flushPromises()
    }
    wrapper.unmount()
  })
})
