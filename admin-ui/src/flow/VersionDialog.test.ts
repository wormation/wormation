import { create } from '@bufbuild/protobuf'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, test, vi } from 'vitest'

import { versionClient } from '@/api/client'
import { confirmState, settleConfirm } from '@/composables/useConfirm'
import {
  CleanUpRevisionsResponseSchema, CompareVersionsResponseSchema, ListVersionsResponseSchema,
  PreviewRevisionCleanupResponseSchema,
} from '@/gen/wormation/v1/version_pb'

import VersionDialog from './VersionDialog.vue'

vi.mock('@/api/client', () => ({
  versionClient: {
    compareVersions: vi.fn(), listVersions: vi.fn(),
    previewRevisionCleanup: vi.fn(), cleanUpRevisions: vi.fn(),
  },
  errorMessage: (error: Error) => error.message,
}))

enableAutoUnmount(afterEach)

const position = { field: 'position', beforeJson: '{"x":0,"y":0}', afterJson: '{"x":20,"y":10}' }

async function openDialog(mode: 'publish' | 'history') {
  const dialog = mount(VersionDialog, {
    props: { open: false, mode, canRestore: true, flowId: 'flow', draftVersion: 2n, publishedVersion: 1n },
    global: {
      renderStubDefaultSlot: true,
      stubs: { DialogContent: true, SimpleSelect: true, RetentionPolicy: true },
    },
  })
  await dialog.setProps({ open: true })
  await flushPromises()
  return dialog
}

async function openCleanup() {
  vi.mocked(versionClient.listVersions).mockResolvedValue(create(ListVersionsResponseSchema, {
    versions: [{ version: 1n }], nextBefore: 1n,
  }))
  vi.mocked(versionClient.compareVersions).mockResolvedValue(create(CompareVersionsResponseSchema))
  const dialog = await openDialog('history')
  expect(dialog.text()).not.toContain('Clean up revisions')
  await dialog.setProps({ canCleanUp: true, canRestore: false })
  const click = async (label: string) => {
    const button = dialog.findAll('button').find((b) => b.text() === label)
    if (!button) throw new Error(`Missing ${label}`)
    await button.trigger('click')
    await flushPromises()
  }
  await click('Clean up revisions')
  return { dialog, click }
}

const preview = create(PreviewRevisionCleanupResponseSchema, {
  name: 'Orders', pinnedVersions: [7n], more: true,
  review: {
    flowId: 'flow', draftVersion: 12n, publishedVersion: 4n,
    versions: [1n, 2n, 3n, 5n, 6n, 8n, 9n],
  },
})

test('review shows gaps and protected versions; cancel never deletes', async () => {
  vi.mocked(versionClient.previewRevisionCleanup).mockResolvedValueOnce(preview)
  const { dialog, click } = await openCleanup()
  expect(dialog.text()).toContain('v1–v3, v5–v6, v8–v9')
  expect(dialog.text()).toContain('v7')
  expect(dialog.text()).toContain('ignores retention settings')
  expect(dialog.text()).toContain('More revisions qualify')
  await click('Delete 7 revisions')
  expect(confirmState.open).toBe(true)
  expect(confirmState.title).toContain('7 revisions')
  expect(confirmState.message).toContain('Orders')
  expect(confirmState.message).toContain('overrides retention')
  settleConfirm(false)
  await flushPromises()
  await click('Cancel')
  expect(versionClient.cleanUpRevisions).not.toHaveBeenCalled()
  expect(dialog.text()).toContain('Load older versions')
})

test('confirm sends exactly the review and resets obsolete comparisons and paging', async () => {
  vi.mocked(versionClient.previewRevisionCleanup).mockResolvedValueOnce(preview)
  vi.mocked(versionClient.cleanUpRevisions).mockResolvedValueOnce(create(CleanUpRevisionsResponseSchema, { deleted: 7 }))
  const { dialog, click } = await openCleanup()
  vi.mocked(versionClient.listVersions).mockResolvedValueOnce(create(ListVersionsResponseSchema))
  await click('Delete 7 revisions')
  expect(versionClient.cleanUpRevisions).not.toHaveBeenCalled()
  settleConfirm(true)
  await flushPromises()
  expect(versionClient.cleanUpRevisions).toHaveBeenLastCalledWith({ review: preview.review, confirm: true, ignoreRetention: true })
  expect(dialog.text()).not.toContain('Load older versions')
  expect(dialog.find('[aria-label="Version diff"]').exists()).toBe(false)
  expect(dialog.emitted('restored')).toBeUndefined()
})

test('a stale review requires a new preview and protected revisions have no delete action', async () => {
  vi.mocked(versionClient.previewRevisionCleanup).mockResolvedValueOnce(preview).mockResolvedValueOnce(
    create(PreviewRevisionCleanupResponseSchema, { review: { flowId: 'flow', draftVersion: 12n } }),
  )
  vi.mocked(versionClient.cleanUpRevisions).mockRejectedValueOnce(new Error('Revision history changed.'))
  const { dialog, click } = await openCleanup()
  await click('Delete 7 revisions')
  settleConfirm(true)
  await flushPromises()
  expect(dialog.get('[role="alert"]').text()).toContain('Revision history changed')
  expect(dialog.text()).not.toContain('Delete 7 revisions')
  await click('Preview again')
  expect(dialog.text()).toContain('All remaining revisions are protected')
  expect(dialog.text()).not.toContain('Delete')
})

test('a layout-only draft has no changes to review and can still be published', async () => {
  vi.mocked(versionClient.compareVersions).mockResolvedValueOnce(create(CompareVersionsResponseSchema, {
    changedNodes: [{ nodeId: 'moved', fields: [position] }],
  }))

  const dialog = await openDialog('publish')
  const diff = dialog.get('[aria-label="Version diff"]')
  expect(diff.text()).toContain('No changes to review.')
  expect(diff.find('details').exists()).toBe(false)
  const confirm = dialog.get('button:last-child')
  expect(confirm.text()).toBe('Confirm publish')
  expect(confirm.attributes('disabled')).toBeUndefined()
})

test.each(['publish', 'history'] as const)('%s review keeps node configuration changes', async (mode) => {
  vi.mocked(versionClient.listVersions).mockResolvedValue(create(ListVersionsResponseSchema, {
    versions: [{ version: 1n }],
  }))
  vi.mocked(versionClient.compareVersions).mockResolvedValueOnce(create(CompareVersionsResponseSchema, {
    changedNodes: [{
      nodeId: 'edited',
      fields: [position, { field: 'config.position', beforeJson: '1', afterJson: '2' }],
    }],
  }))

  const dialog = await openDialog(mode)
  const diff = dialog.get('[aria-label="Version diff"]')
  expect(diff.findAll('dt').map((field) => field.text())).toEqual(
    mode === 'publish' ? ['config.position'] : ['position', 'config.position'],
  )
})
