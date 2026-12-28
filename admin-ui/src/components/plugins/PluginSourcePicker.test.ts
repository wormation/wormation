import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { pluginClient } from '@/api/client'
import {
  FetchPluginResponseSchema, GetPluginFetchResponseSchema, ListPluginSourcesResponseSchema, PluginDisposition, PluginVersionSchema,
} from '@/gen/wormation/v1/plugin_pb'
import PluginSourcePicker from './PluginSourcePicker.vue'

vi.mock('@/api/client', () => ({
  pluginClient: { fetchPlugin: vi.fn(), getPluginFetch: vi.fn() },
  errorMessage: (error: Error) => error.message,
}))

beforeEach(() => {
  vi.useFakeTimers()
  vi.resetAllMocks()
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'selection' }))
})
afterEach(() => { vi.useRealTimers() })

function open() {
  return mount(PluginSourcePicker, {
    props: {
      plugin: create(PluginVersionSchema, { package: 'internal-id', version: '1.0.0', installation: 'installed' }),
      catalog: create(ListPluginSourcesResponseSchema, {
        discoveryEnabled: true,
        githubReleaseRevision: 7n,
        instances: [{ id: 'forge', enabled: true, name: 'Team', provider: 'gitlab', baseUrl: 'https://code.example.org', revision: 3n }],
        sources: [{ id: 'registered', name: 'Secret', package: 'internal-id' }],
      }),
    },
  })
}

it('uses the selected GitHub repository and binding through pagination and exact preview', async () => {
  const view = open()
  try {
    vi.mocked(pluginClient.getPluginFetch)
      .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, { ready: true, more: true,
        githubRepository: { name: 'team/published', id: 21n }, releases: [{ package: 'internal-id', tag: 'v3.0.0' }] }))
      .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, { ready: true, releases: [
        { package: 'other', tag: 'v1.0.0' }, { package: 'internal-id', tag: 'v1.0.0' },
      ] }))
      .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, { ready: true,
        comparison: { installation: 'installed', disposition: PluginDisposition.LINKABLE },
        preview: { package: 'internal-id', version: '1.0.0', origin: { repository: 'team/published' } },
      }))
    await view.get('input').setValue('team/published')
    await view.get('form').trigger('submit')
    await vi.advanceTimersByTimeAsync(1000)
    expect(view.text()).toContain('Check next page')
    expect(pluginClient.fetchPlugin).toHaveBeenCalledTimes(1)
    await view.get('form').trigger('submit')
    await vi.advanceTimersByTimeAsync(2000)
    const calls = vi.mocked(pluginClient.fetchPlugin).mock.calls.map(([r]) => r)
    expect(calls.map(r => r.expectedReleaseRevision)).toEqual([7n, 7n, 7n])
    expect(calls).toMatchObject([
      { page: 0, target: { case: 'openGithubRepository', value: 'team/published' } },
      { page: 1, target: { case: 'github', value: { name: 'team/published', id: 21n } } },
      { target: { case: 'preview', value: { listingId: 'selection', index: 1 } } },
    ])
    expect(view.emitted('verified')).toHaveLength(1)
  } finally {
    view.unmount()
  }
})

it('keeps private names local and requires selection among named forge results', async () => {
  const view = open()
  try {
    await view.get('select').setValue('forge')
    expect(view.get('input').element.value).toBe('')
    await view.get('input').setValue('project')
    expect(pluginClient.fetchPlugin).not.toHaveBeenCalled()
    vi.mocked(pluginClient.getPluginFetch)
      .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, { ready: true, search: {
        repositories: [{ id: 21n, name: 'owner/project' }, { id: 22n, name: 'other/project' }],
      } }))
      .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, { ready: true, releases: [
        { package: 'internal-id', tag: 'v2.0.0' },
      ] }))
    await view.get('form').trigger('submit')
    await vi.advanceTimersByTimeAsync(1000)
    expect(view.text()).toContain('gitlab · https://code.example.org')
    expect(view.text()).toContain('owner/project')
    expect(view.get('button[type=submit]').element.hasAttribute('disabled')).toBe(true)
    await view.findAll('input[type=radio]')[1]?.setValue(true)
    await view.get('form').trigger('submit')
    await vi.advanceTimersByTimeAsync(1000)
    expect(view.text()).toContain('No eligible release')
    expect(vi.mocked(pluginClient.fetchPlugin).mock.calls.map(([r]) => r.target)).toMatchObject([
      { case: 'marketplace', value: { instanceId: 'forge', revision: 3n, operation: { case: 'search', value: 'project' } } },
      { case: 'marketplace', value: { instanceId: 'forge', operation: { case: 'repository', value: { id: 22n } } } },
    ])
    await view.get('select').setValue('github')
    expect(view.get('input').element.value).toBe('')
    expect(view.text()).not.toContain('owner/project')
  } finally {
    view.unmount()
  }
})

it('drops pending results on source change and respects retry delays without polling', async () => {
  const view = open()
  try {
    await view.get('select').setValue('registered')
    await view.get('form').trigger('submit')
    await flushPromises()
    await view.get('select').setValue('github')
    await vi.advanceTimersByTimeAsync(1000)
    expect(pluginClient.getPluginFetch).not.toHaveBeenCalled()
    vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, {
      ready: true, error: 'Quota reached', retrySeconds: 30,
    }))
    await view.get('input').setValue('org/demo')
    await view.get('form').trigger('submit')
    await vi.advanceTimersByTimeAsync(1000)
    expect(view.text()).toContain('Retry in 30s')
    await view.get('form').trigger('submit')
    await view.get('select').setValue('registered')
    expect(view.get('button[type=submit]').element.hasAttribute('disabled')).toBe(false)
    await view.get('select').setValue('github')
    expect(view.get('button[type=submit]').element.hasAttribute('disabled')).toBe(true)
    await vi.advanceTimersByTimeAsync(31000)
    expect(pluginClient.fetchPlugin).toHaveBeenCalledTimes(2)
    expect(view.get('button[type=submit]').element.hasAttribute('disabled')).toBe(false)
    expect(view.emitted('verified')).toBeUndefined()
  } finally {
    view.unmount()
  }
})
