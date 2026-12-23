import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { expect, it, vi } from 'vitest'
import { credentialClient } from '@/api/client'
import { BrowseRemoteDirectoryResponseSchema } from '@/gen/wormation/v1/credential_pb'
import RemotePathField from './RemotePathField.vue'

vi.mock('@/stores/auth', () => ({ useAuthStore: () => ({ user: { tenantId: 'tenant' } }) }))
vi.mock('@/api/client', () => ({
  credentialClient: { browseRemoteDirectory: vi.fn() }, errorMessage: String,
}))

it('invalidates jump navigation and keeps a manual path on SSH-only servers', async () => {
  const browse = vi.mocked(credentialClient.browseRemoteDirectory)
    .mockResolvedValueOnce(create(BrowseRemoteDirectoryResponseSchema, { path: '/home', directories: ['/home/a b'] }))
    .mockRejectedValueOnce(new Error('SFTP unavailable'))
  const view = mount(RemotePathField, { props: {
    label: 'Working Directory', inputId: 'dir', modelValue: '{{ $json.dir }}', credential: 'login', jump: 'jump',
  } })
  expect(browse).not.toHaveBeenCalled()
  await view.get('button').trigger('click')
  await flushPromises()
  expect(browse.mock.calls[0]?.[0]).toEqual({ credentialId: 'login', jumpId: 'jump', protocol: 'ssh', path: undefined, includeFiles: false })
  expect(view.text()).toContain('a b')
  await view.setProps({ jump: 'new' })
  expect(view.text()).not.toContain('a b')
  expect(view.emitted('update:modelValue')).toBeUndefined()
  await view.get('button').trigger('click')
  await flushPromises()
  expect(view.text()).toContain('SFTP unavailable')
  await view.get('div').trigger('keydown', { key: 'Escape' })
  await view.get('input').setValue('/manual')
  expect(view.emitted('update:modelValue')).toEqual([['/manual']])
  view.unmount()
})

it('browses FTP folders and files with the selected credential', async () => {
  const browse = vi.mocked(credentialClient.browseRemoteDirectory).mockReset()
    .mockResolvedValue(create(BrowseRemoteDirectoryResponseSchema, { path: '/in', files: ['/in/a.csv'], filesIncluded: true }))
  for (const file of [true, false]) {
    const view = mount(RemotePathField, { props: {
      label: 'Remote path', inputId: 'path', modelValue: '', credential: 'login', protocol: 'ftp', file,
    } })
    await view.get('button').trigger('click')
    await flushPromises()
    expect(browse.mock.lastCall?.[0]).toMatchObject({ credentialId: 'login', jumpId: undefined, protocol: 'ftp', includeFiles: file })
    expect(view.text().includes('a.csv')).toBe(file)
    view.unmount()
  }
})
