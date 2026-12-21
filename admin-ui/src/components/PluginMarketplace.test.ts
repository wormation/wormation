import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { flushPromises, mount } from '@vue/test-utils'
import { expect, it, vi } from 'vitest'
import { credentialClient, pluginClient } from '@/api/client'
import { CredentialSchema, ListCredentialsResponseSchema } from '@/gen/wormation/v1/credential_pb'
import CredentialEditor from './CredentialEditor.vue'
import SimpleSelect from './SimpleSelect.vue'
import type { GetPluginFetchResponse } from '@/gen/wormation/v1/plugin_pb'
import { FetchPluginResponseSchema, GetPluginFetchResponseSchema, ListPluginSourcesResponseSchema, PluginFetchPhase, SearchPluginsResponseSchema } from '@/gen/wormation/v1/plugin_pb'
import PluginMarketplace from './PluginMarketplace.vue'
import MarketplaceRepository from './MarketplaceRepository.vue'
import { GithubLimitReason, MarketplaceInstanceSchema, PluginOriginSchema } from '@/gen/wormation/v1/plugin_pb'

vi.mock('@/stores/auth', () => ({ useAuthStore: () => ({ administrator: true }) }))
vi.mock('@/api/client', () => ({
  credentialClient: { listCredentials: vi.fn() },
  pluginClient: { listPluginSources: vi.fn(), searchPlugins: vi.fn(), fetchPlugin: vi.fn(), getPluginFetch: vi.fn(), saveMarketplaceInstance: vi.fn() },
  errorMessage: (error: Error) => error.message,
}))

it('retains the submitted page, distinguishes stale data from quota and never polls or retries on expiry', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, instances: [{ id: 'alternate', provider: 'github', enabled: true }],
  }))
  const search = vi.mocked(pluginClient.searchPlugins).mockClear()
    .mockResolvedValueOnce(create(SearchPluginsResponseSchema, {
      more: true, staleAgeSeconds: 700, retrySeconds: 1,
      repositories: [{ name: 'org/old' }],
      quota: { remaining: 0, limit: 10, resetEpoch: BigInt(Math.floor(Date.now() / 1000) + 10) },
    }))
    .mockRejectedValueOnce(new ConnectError('Limited', Code.ResourceExhausted, { 'retry-after': '5' }))
    .mockRejectedValueOnce(new Error('Legacy server error'))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    expect(view.text()).toContain('Anonymous')
    await view.get('input').setValue('original')
    await view.get('form').trigger('submit')
    await flushPromises()
    expect(view.text()).toContain('0 remaining')
    expect(view.text()).toContain('resets')
    expect(view.text()).toContain('Cached results, 11 minutes old')
    await view.get('input').setValue('edited')
    const next = view.findAll('button').find(b => b.text() === 'Next results')
    await next?.trigger('click')
    await flushPromises()
    expect(search.mock.lastCall?.[0]).toEqual({ query: 'original', page: 1 })
    expect(view.text()).toContain('“original” · page 1')
    expect(next?.attributes('disabled')).toBeDefined()
    await vi.advanceTimersByTimeAsync(11000)
    expect(search).toHaveBeenCalledTimes(2)
    expect(next?.attributes('disabled')).toBeUndefined()
    expect(view.text()).not.toContain('remaining')
    await view.get('form').trigger('submit')
    await flushPromises()
    expect(view.text()).toContain('Legacy server error')
    await view.get('select').setValue('alternate')
    expect(view.text()).not.toContain('Cached results')
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('uses the bound public job on open and never falls back to anonymous search', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, githubCredentialId: 'ref', githubRevision: 7n,
  }))
  vi.mocked(pluginClient.searchPlugins).mockClear()
  const fetch = vi.mocked(pluginClient.fetchPlugin).mockClear().mockResolvedValue(create(FetchPluginResponseSchema, { id: 'job' }))
  vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, {
    ready: true, error: 'Access denied',
  }))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    expect(view.text()).toContain('Authenticated · public only')
    expect(fetch).not.toHaveBeenCalled()
    await view.get('form').trigger('submit')
    await vi.advanceTimersByTimeAsync(1100)
    expect(fetch.mock.lastCall?.[0].target).toMatchObject({ case: 'publicGithub', value: { expectedRevision: 7n } })
    expect(view.text()).toContain('Access denied')
    expect(view.text()).not.toContain('remaining')
    expect(pluginClient.searchPlugins).not.toHaveBeenCalled()
  } finally {
    fetch.mockClear()
    view.unmount()
    vi.useRealTimers()
  }
})

it('keeps private registrations out of public search and fetches no bundles on search', async () => {
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true,
    sources: [{ name: 'Private fixture', repository: 'https://private.example/repo' }],
  }))
  vi.mocked(pluginClient.searchPlugins).mockResolvedValue(create(SearchPluginsResponseSchema, {
    partial: true,
    repositories: [{ id: 3n, name: 'example/public', installed: true }, { id: 4n, name: 'example/other' }],
  }))
  const view = mount(PluginMarketplace, {
    props: { installed: [], modelValue: 'Private sources' },
    global: { stubs: { SegmentedControl: true } },
  })
  await flushPromises()
  expect(view.text()).toContain('Private fixture')
  expect(pluginClient.searchPlugins).not.toHaveBeenCalled()
  await view.setProps({ modelValue: 'Marketplace' })
  await view.get('input').setValue('format')
  await view.get('form').trigger('submit')
  await flushPromises()
  expect(pluginClient.searchPlugins).toHaveBeenCalledWith({ query: 'format', page: 0 }, expect.anything())
  expect(view.text()).not.toContain('private.example')
  expect(view.text()).toContain('partial results')
  expect(view.text()).toContain('Installed')
  expect(view.text()).toContain('Not installed')
  expect(view.get('a').attributes('href')).toBe('https://github.com/example/public')
  expect(pluginClient.fetchPlugin).not.toHaveBeenCalled()
  view.unmount()
})

it.each([
  ['', '', 'GitHub · github.com', 'GitHub', 'wormation/first'],
  ['', '', 'GitHub · github.com', 'GitHub', 'Wormation/second'],
  ['forgejo', 'https://codeberg.org', 'Engineering · Forgejo · codeberg.org', 'Codeberg', 'wormation/first'],
  ['forgejo', 'https://codeberg.org', 'Engineering · Forgejo · codeberg.org', 'Codeberg', 'Wormation/second'],
  ['gitlab', 'https://git.example.net:8443/dev', 'Engineering · GitLab · git.example.net:8443/dev', '', 'acme/tools/format'],
  ['forgejo', 'https://git.example.org', 'Engineering · Forgejo · git.example.org', '', 'acme/format'],
])('shows %s %s source %s and owner %s for %s through Versions', async (provider, baseUrl, source, owner, name) => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, instances: [{ id: 'forge', name: 'Engineering', provider, baseUrl, enabled: true }],
  }))
  const search = create(SearchPluginsResponseSchema, { repositories: [{ name, installed: name.endsWith('first') }] })
  vi.mocked(pluginClient.searchPlugins).mockResolvedValue(search)
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'query' }))
  vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, { ready: true, search }))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    if (provider) await view.get('select').setValue('forge')
    await view.get('form').trigger('submit')
    await vi.advanceTimersByTimeAsync(1000)
    const check = () => {
      expect(view.text()).toContain(`Source: ${source}`)
      if (owner) expect(view.text()).toContain(`Official: Repository owned by the Wormation organization on ${owner}`)
      else expect(view.text()).not.toContain('Official')
    }
    check()
    expect(view.get('a').attributes('href')).toBe(`${baseUrl || 'https://github.com'}/${name}`)
    await view.findAll('button').find(b => b.text() === 'Versions')?.trigger('click')
    await vi.advanceTimersByTimeAsync(1000)
    expect(view.get('strong').text()).toBe(name)
    check()
    const fetch = vi.mocked(pluginClient.fetchPlugin)
    expect(fetch.mock.lastCall?.[0].allowCachedVersions).toBe(!provider)
    await view.findAll('button').find(b => b.text() === 'Refresh versions')?.trigger('click')
    await vi.advanceTimersByTimeAsync(1000)
    expect(fetch.mock.lastCall?.[0].allowCachedVersions).toBe(false)
    view.vm.updates(create(PluginOriginSchema, { instanceId: 'missing', instanceName: 'Removed' }))
    await flushPromises()
    expect(view.text()).toContain('Removed is disabled or no longer registered.')
    expect(view.text()).not.toContain('Source:')
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('sets Include prereleases from the installed release on each update check', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, { discoveryEnabled: true }))
  const fetch = vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'listing' }))
  vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, { ready: true }))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    for (const prerelease of [true, false]) {
      fetch.mockClear()
      const job = view.vm.updates(create(PluginOriginSchema, {
        repository: 'wormation/plugin-paperless-ngx', repositoryId: 42n, tag: 'v0.1.0', prerelease,
      }))
      await vi.advanceTimersByTimeAsync(1000)
      await job
      expect(fetch.mock.lastCall?.[0].prerelease).toBe(prerelease)
      expect(fetch).toHaveBeenCalledTimes(1)
      expect(fetch.mock.lastCall?.[0]).toMatchObject({
        target: { case: 'github', value: { id: 42n, name: 'wormation/plugin-paperless-ngx' } },
        allowCachedVersions: false, expectedReleaseRevision: 0n,
      })
      expect(view.get<HTMLInputElement>('input[type="checkbox"]').element.checked).toBe(prerelease)
    }
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('opens an unindexed repository without Search and previews the fresh listing with its revision', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, githubBrowseEnabled: true, githubReleaseRevision: 7n, githubReleaseCredentialId: 'core',
  }))
  const search = vi.mocked(pluginClient.searchPlugins).mockClear()
  const fetch = vi.mocked(pluginClient.fetchPlugin).mockClear().mockResolvedValue(create(FetchPluginResponseSchema, { id: 'fresh' }))
  vi.mocked(pluginClient.getPluginFetch)
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, {
      ready: true, githubRepository: { name: 'org/new', id: 33n },
      releases: [{ tag: 'v1.2.0', package: 'new' }], quota: { remaining: 123 },
      githubUpdate: { repository: 'org/new', repositoryId: 33n, package: 'new', stable: '1.2.0' },
    }))
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, {
      ready: true, error: 'Reserved for Preview', limitReason: GithubLimitReason.PREVIEW_RESERVE, retrySeconds: 30,
    }))
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, { ready: true, error: 'Release changed' }))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    await view.get('input[aria-label="GitHub repository"]').setValue('org/new')
    await view.get('form[aria-label="Open GitHub repository"]').trigger('submit')
    await vi.advanceTimersByTimeAsync(1000)
    expect(fetch.mock.lastCall?.[0]).toMatchObject({
      target: { case: 'openGithubRepository', value: 'org/new' }, allowCachedVersions: false, expectedReleaseRevision: 7n,
    })
    expect(view.text()).toContain('123 remaining')
    expect(view.text()).toContain('v1.2.0')
    expect(view.emitted('githubUpdate')?.[0]).toMatchObject(['', { repositoryId: 33n }])
    await view.findAll('button').find(b => b.text() === 'Refresh versions')?.trigger('click')
    await vi.advanceTimersByTimeAsync(1000)
    expect(view.text()).toContain('Reserved for Preview')
    expect(view.text()).toContain('v1.2.0')
    await view.findAll('button').find(b => b.text() === 'Preview')?.trigger('click')
    await vi.advanceTimersByTimeAsync(1000)
    expect(fetch.mock.lastCall?.[0]).toMatchObject({
      target: { case: 'preview', value: { listingId: 'fresh', index: 0 } }, expectedReleaseRevision: 7n,
    })
    expect(view.text()).toContain('Release changed')
    expect(search).not.toHaveBeenCalled()
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('rejects ambiguous forge roots and non-organization repositories', () => {
  for (const root of ['http://codeberg.org', 'https://codeberg.org.evil', 'https://user@codeberg.org',
    'https://codeberg.org:8443', 'https://codeberg.org/a', 'https://codeberg.org?', 'https://codeberg.org#']) {
    const instance = create(MarketplaceInstanceSchema, { provider: 'forgejo', baseUrl: root, name: 'GitHub' })
    expect(mount(MarketplaceRepository, { props: { instance, name: 'wormation/repo' } }).text()).not.toContain('Official')
  }
  for (const name of ['wormation-tools/repo', 'other/wormation', 'fork/repo', 'wormation/a/b', 'wormation/']) {
    expect(mount(MarketplaceRepository, { props: { name, instance: undefined } }).text()).not.toContain('Official')
  }
})

it('drops late results and binds repository selection to the selected instance revision', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true,
    instances: ['one', 'two'].map(id => ({
      id, name: id === 'one' ? 'Official host' : 'GitHub', provider: 'forgejo', enabled: true,
      baseUrl: id === 'one' ? 'https://codeberg.org' : 'https://two.example', revision: 3n,
    })),
  }))
  const fetch = vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'query' }))
  const status = vi.mocked(pluginClient.getPluginFetch)
  const reply = (installed: boolean) => create(GetPluginFetchResponseSchema, {
    ready: true, search: { repositories: [{ id: 42n, name: 'wormation/repo', installed }] },
  })
  status.mockImplementationOnce(() => new Promise<GetPluginFetchResponse>(resolve => {
    setTimeout(() => resolve(reply(true)), 1500)
  })).mockResolvedValueOnce(reply(false))
  const view = mount(PluginMarketplace, {
    props: { installed: [], modelValue: 'Marketplace' },
    global: { stubs: { SegmentedControl: true } },
  })
  try {
    await flushPromises()
    await view.get('select').setValue('one')
    await view.get('input').setValue('private')
    await view.get('form').trigger('submit')
    await vi.advanceTimersByTimeAsync(1000)
    await view.get('select').setValue('two')
    expect(view.get('input').element.value).toBe('')
    await view.get('form').trigger('submit')
    await vi.advanceTimersByTimeAsync(1000)
    await vi.advanceTimersByTimeAsync(500)
    expect(view.get('a').attributes('href')).toBe('https://two.example/wormation/repo')
    expect(view.text()).toContain('Source: GitHub · Forgejo · two.example')
    expect(view.text()).toContain('Not installed')
    expect(view.text()).not.toContain('Official:')
    await view.findAll('button').find(b => b.text() === 'Versions')?.trigger('click')
    expect(fetch.mock.lastCall?.[0].target).toMatchObject({
      case: 'marketplace', value: { instanceId: 'two', revision: 3n, operation: { case: 'repository', value: { id: 42n } } },
    })
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('edits one of two Forgejo instances without changing its root or the other entry', async () => {
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true,
    instances: ['first', 'second'].map(id => ({
      id, name: id, provider: 'forgejo', enabled: true, baseUrl: `https://${id}.example`, revision: 5n,
    })),
  }))
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, {
    credentials: [
      { id: 'wrong', type: 'forgejoApi', name: 'Other host', publicMeta: { baseUrl: 'https://first.example' } },
      { id: 'basic', type: 'httpBasic', name: 'Git password' },
    ],
  }))
  const view = mount(PluginMarketplace, {
    props: { installed: [], modelValue: 'Marketplace instances' },
    global: { stubs: { SegmentedControl: true, CredentialEditor: true, SimpleSelect: true } },
  })
  await flushPromises()
  await view.findAll('button').filter(b => b.text() === 'Edit')[1]?.trigger('click')
  await flushPromises()
  expect(view.get('input[type="url"]').attributes('disabled')).toBeDefined()
  expect(view.getComponent(SimpleSelect).props('options')).toEqual([{ label: 'Anonymous', value: 'anonymous' }])
  await view.get('[aria-label="Create credential"]').trigger('click')
  const editor = view.getComponent(CredentialEditor)
  expect(editor.props()).toMatchObject({ open: true, allowedTypes: ['forgejoApi'], initialBaseUrl: 'https://second.example', lockBaseUrl: true })
  const credential = create(CredentialSchema, { id: 'api', type: 'forgejoApi', name: 'Read only', publicMeta: { baseUrl: 'https://second.example' } })
  editor.vm.$emit('saved', credential)
  editor.vm.$emit('update:open', false)
  await flushPromises()
  await view.get('[aria-label="Edit credential"]').trigger('click')
  expect(editor.props('credential')).toEqual(credential)
  editor.vm.$emit('saved', create(CredentialSchema, { ...credential, name: 'Updated' }))
  editor.vm.$emit('update:open', false)
  await flushPromises()
  expect(view.getComponent(SimpleSelect).props('options')).toContainEqual({ label: 'Updated', value: 'api' })
  await view.get('input[type="checkbox"]').setValue(false)
  await view.get('form').trigger('submit')
  expect(pluginClient.saveMarketplaceInstance).toHaveBeenCalledWith({
    instance: expect.objectContaining({ id: 'second', revision: 5n, enabled: false, credentialId: 'api', baseUrl: 'https://second.example' }),
  })
  view.unmount()
})

it('derives a new instance URL from its API credential and clears it when switching providers', async () => {
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, { discoveryEnabled: true }))
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, {}))
  const view = mount(PluginMarketplace, {
    props: { installed: [], modelValue: 'Marketplace instances' },
    global: { stubs: { SegmentedControl: true, CredentialEditor: true, SimpleSelect: true } },
  })
  await flushPromises()
  await view.findAll('button').find(b => b.text() === 'Add instance')?.trigger('click')
  await view.get('select').setValue('gitlab')
  await flushPromises()
  const editor = view.getComponent(CredentialEditor)
  expect(editor.props('allowedTypes')).toEqual(['gitlabApi'])
  editor.vm.$emit('saved', create(CredentialSchema, { id: 'api', type: 'gitlabApi', publicMeta: { baseUrl: 'https://example.org/dev' } }))
  await flushPromises()
  expect(view.get<HTMLInputElement>('input[type="url"]').element.value).toBe('https://example.org/dev')
  await view.get('select').setValue('forgejo')
  expect(view.get<HTMLInputElement>('input[type="url"]').element.value).toBe('')
  expect(view.getComponent(SimpleSelect).props('modelValue')).toBe('anonymous')
  view.unmount()
})

it('keeps waiting through a long validation and pauses for explicit review', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    sources: [{ id: 'source', name: 'Example' }],
  }))
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'job' }))
  const status = vi.mocked(pluginClient.getPluginFetch)
  status.mockResolvedValueOnce(create(GetPluginFetchResponseSchema, {
    ready: true, releases: [{ package: 'example', tag: 'v1.0.0' }],
  })).mockResolvedValueOnce(create(GetPluginFetchResponseSchema, { phase: PluginFetchPhase.DOWNLOADING }))
    .mockResolvedValue(create(GetPluginFetchResponseSchema, {
      phase: PluginFetchPhase.VALIDATING, validationLog: ['0.4s  Compiling with Wasmtime.'],
    }))
  const view = mount(PluginMarketplace, {
    props: { installed: [], modelValue: 'Private sources' },
    global: { stubs: { SegmentedControl: true } },
  })
  try {
    await flushPromises()
    const click = async (label: string) => {
      const button = view.findAll('button').find(b => b.text() === label)
      if (!button) throw new Error(`Missing ${label}`)
      await button.trigger('click')
    }
    const current = () => view.get('[aria-current="step"]').text()
    await click('Refresh versions')
    expect(view.text()).not.toContain('Source: GitHub')
    await vi.advanceTimersByTimeAsync(1000)
    await click('Preview')
    expect(current()).toBe('Queue')
    await vi.advanceTimersByTimeAsync(1000)
    expect(current()).toBe('Download')
    await vi.advanceTimersByTimeAsync(130_000)
    expect(current()).toBe('Validate')
    expect(view.get('details').element.open).toBe(true)
    expect(view.get('[role="log"]').text()).toContain('Compiling with Wasmtime.')
    expect(view.text()).not.toContain('Install version')
    status.mockResolvedValue(create(GetPluginFetchResponseSchema, {
      ready: true, validationLog: ['132.0s  Component loaded.'],
      preview: { package: 'example', version: '1.0.0', origin: { repository: 'private/repo', tag: 'v1.0.0' } },
    }))
    await vi.advanceTimersByTimeAsync(3000)
    expect(current()).toBe('Review')
    expect(view.text()).toContain('private/repo · v1.0.0 · Unsigned')
    expect(view.get('details').element.open).toBe(false)
    expect(view.get('[role="log"]').text()).toContain('Component loaded.')
    expect(view.text()).toContain('Install version')
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})
