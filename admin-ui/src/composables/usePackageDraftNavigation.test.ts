import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { beforeEach, expect, it, vi } from 'vitest'

import { PackageReleaseKeySchema } from '@/gen/wormation/v1/flow_package_pb'
import { confirmState, settleConfirm } from './useConfirm'
import { packageEditQuery, usePackageDraftNavigation } from './usePackageDraftNavigation'

const mocks = vi.hoisted(() => ({
  push: vi.fn(), seedPackageDraft: vi.fn(), getPackageDraft: vi.fn(), refresh: vi.fn(),
}))
vi.mock('@/api/client', () => ({ packageClient: mocks }))
vi.mock('vue-router', () => ({
  useRoute: () => ({ query: { hideUnused: '1' } }),
  useRouter: () => ({ push: mocks.push }),
}))
vi.mock('vue-sonner', () => ({ toast: { error: vi.fn() } }))

const packageName = 'acme/orders'
const release = create(PackageReleaseKeySchema, { packageName, version: '2.0.0', digest: 'exact' })
beforeEach(() => {
  vi.resetAllMocks()
  settleConfirm(false)
})

it('keeps new-release intent through member and test links without carrying run state', () => {
  expect(packageEditQuery({ newRelease: '1', hideUnused: '1', run: 'test', draftMember: 'private' }))
    .toEqual({ newRelease: '1', hideUnused: '1' })
})

it('uses the exact release when switching to edit and clears the alternate button on later prompts', async () => {
  const open = usePackageDraftNavigation(mocks.refresh)
  const edit = open({ mode: 'prepare', packageName, release })
  expect(confirmState.alternateLabel).toBe('Edit v2')
  settleConfirm('alternate')
  await edit
  expect(mocks.push).toHaveBeenCalledWith({
    name: 'package-draft', params: { name: packageName }, query: { version: '2.0.0', digest: 'exact', hideUnused: '1' },
  })
  const create = open({ mode: 'create', release, deprecated: true })
  expect(confirmState.alternateLabel).toBeUndefined()
  settleConfirm(false)
  await create
  expect(mocks.push).toHaveBeenCalledTimes(1)
  expect(mocks.seedPackageDraft).not.toHaveBeenCalled()
})

it('lets the editor decline a concurrently created draft without replacing it', async () => {
  const open = usePackageDraftNavigation(mocks.refresh)
  mocks.seedPackageDraft.mockRejectedValueOnce(new ConnectError('exists', Code.AlreadyExists))
  const create = open({ mode: 'create', release })
  settleConfirm(true)
  await vi.waitFor(() => expect(confirmState.title).toBe('Another editor created a draft'))
  settleConfirm(false)
  await create
  expect(mocks.refresh).toHaveBeenCalledWith(packageName)
  expect(mocks.seedPackageDraft).toHaveBeenCalledTimes(1)
  expect(mocks.push).not.toHaveBeenCalled()
})

it('refreshes a missing draft without seeding or navigating', async () => {
  const open = usePackageDraftNavigation(mocks.refresh)
  mocks.getPackageDraft.mockRejectedValueOnce(new ConnectError('gone', Code.NotFound))
  await open({ mode: 'edit', release, hasDraft: true })
  expect(mocks.refresh).toHaveBeenCalledWith(packageName)
  expect(mocks.seedPackageDraft).not.toHaveBeenCalled()
  expect(mocks.push).not.toHaveBeenCalled()
})
