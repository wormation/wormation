// @vitest-environment jsdom
import { create } from '@bufbuild/protobuf'
import { flushPromises, shallowMount } from '@vue/test-utils'
import { beforeEach, expect, it, vi } from 'vitest'

import { confirmState, settleConfirm } from '@/composables/useConfirm'
import { PackageDraftSchema } from '@/gen/wormation/v1/flow_package_pb'
import PackageDraftView from './PackageDraftView.vue'

const api = vi.hoisted(() => ({
  getPackageDraft: vi.fn(), discardPackageDraft: vi.fn(), savePackageDraft: vi.fn(), replace: vi.fn(),
}))
vi.mock('@/api/client', () => ({ packageClient: api, flowClient: {}, errorMessage: String }))
vi.mock('@/stores/auth', () => ({ useAuthStore: () => ({ editor: true, registerTenantLeave: vi.fn() }) }))
vi.mock('vue-router', () => ({
  useRouter: () => ({ replace: api.replace }), useRoute: () => ({ query: { hideUnused: '1' } }),
  onBeforeRouteLeave: vi.fn(),
}))

beforeEach(() => {
  vi.resetAllMocks()
  settleConfirm(false)
})

async function show(discardToken: string) {
  const packageName = 'acme/empty'
  api.getPackageDraft.mockResolvedValue({
    draft: create(PackageDraftSchema, { packageName, revision: 4n, manifest: { title: 'Empty' }, discardToken }),
  })
  const view = shallowMount(PackageDraftView, {
    props: { name: packageName },
    global: { stubs: { RouterLink: true, Button: { template: '<button><slot /></button>' } } },
  })
  await flushPromises()
  return view
}

it('keeps editing available without offering discard on an older server', async () => {
  const view = await show('')
  expect(view.text()).toContain('Save package draft')
  expect(view.text()).not.toContain('Discard draft')
  view.unmount()
})

it('uses the loaded token once, without saving, and replaces the route after success', async () => {
  const view = await show('original')
  const discard = view.findAll('button').find(button => button.text() === 'Discard draft')
  if (!discard) throw new Error('Missing discard action')
  await discard.trigger('click')
  expect(confirmState.cancelLabel).toBe('Keep draft')
  expect(api.discardPackageDraft).not.toHaveBeenCalled()
  api.discardPackageDraft.mockResolvedValue({ hasInstalledRelease: true })
  settleConfirm(true)
  settleConfirm(true)
  await flushPromises()
  expect(api.discardPackageDraft).toHaveBeenCalledExactlyOnceWith({ packageName: 'acme/empty', discardToken: 'original' })
  expect(api.savePackageDraft).not.toHaveBeenCalled()
  expect(api.replace).toHaveBeenCalledExactlyOnceWith({ name: 'library', query: { package: 'acme/empty', hideUnused: '1' } })
  view.unmount()
})
