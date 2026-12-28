import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, expect, it, vi } from 'vitest'
import { credentialClient, pluginClient } from '@/api/client'
import { CredentialSchema, ListCredentialsResponseSchema } from '@/gen/wormation/v1/credential_pb'
import CredentialEditor from './CredentialEditor.vue'
import SimpleSelect from './SimpleSelect.vue'
import type { GetPluginFetchResponse } from '@/gen/wormation/v1/plugin_pb'
import { BrowseGithubResponseSchema, FetchPluginResponseSchema, GetPluginFetchResponseSchema, ListPluginSourcesResponseSchema, PluginFetchPhase, SearchPluginsResponseSchema } from '@/gen/wormation/v1/plugin_pb'
import PluginMarketplace from './PluginMarketplace.vue'
import MarketplaceRepository from './MarketplaceRepository.vue'
import { GithubLimitReason, MarketplaceInstanceSchema, PluginDisposition, PluginOriginSchema } from '@/gen/wormation/v1/plugin_pb'

vi.mock('@/stores/auth', () => ({ useAuthStore: () => ({ administrator: true }) }))
vi.mock('@/api/client', () => ({
  credentialClient: { listCredentials: vi.fn() },
  pluginClient: {
    listPluginSources: vi.fn(), searchPlugins: vi.fn(), browseGithub: vi.fn(), fetchPlugin: vi.fn(),
    getPluginFetch: vi.fn(), saveMarketplaceInstance: vi.fn(), savePluginSource: vi.fn(),
    removePluginSource: vi.fn(), setGithubSearch: vi.fn(), setGithubReleases: vi.fn(),
  },
  errorMessage: (error: Error) => error.message,
}))

beforeEach(() => {
  vi.resetAllMocks()
  vi.mocked(credentialClient.listCredentials).mockResolvedValue(create(ListCredentialsResponseSchema, {}))
  vi.mocked(pluginClient.searchPlugins).mockResolvedValue(create(SearchPluginsResponseSchema, {}))
  vi.mocked(pluginClient.browseGithub).mockResolvedValue(create(BrowseGithubResponseSchema, {
    results: create(SearchPluginsResponseSchema, {}), loaded: 0, ageSeconds: 0, continuation: '',
  }))
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'job' }))
  vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, {
    ready: true, search: create(SearchPluginsResponseSchema, {}),
  }))
})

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

it('loads the bound public GitHub list on open and only searches with non-empty terms', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, githubCredentialId: 'ref', githubRevision: 7n, githubListEnabled: true,
  }))
  const search = vi.mocked(pluginClient.searchPlugins).mockClear()
  const fetch = vi.mocked(pluginClient.fetchPlugin).mockClear().mockResolvedValue(create(FetchPluginResponseSchema, { id: 'job' }))
  vi.mocked(pluginClient.getPluginFetch).mockClear()
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, {
      ready: true, search: { repositories: [{ id: 9n, name: 'org/public-list' }], more: false },
    }))
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, {
      ready: true, error: 'Access denied',
    }))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    expect(view.findAll('button').some(b => b.text().includes('Configure GitHub'))).toBe(false)
    await vi.advanceTimersByTimeAsync(1000)
    expect(fetch.mock.calls[0]?.[0].target).toMatchObject({
      case: 'publicGithubBrowse', value: { expectedRevision: 7n },
    })
    expect(view.text()).toContain('org/public-list')
    const count = fetch.mock.calls.length
    await view.get('form[aria-label="Search plugins"]').trigger('submit')
    await vi.advanceTimersByTimeAsync(1000)
    expect(fetch).toHaveBeenCalledTimes(count)
    await view.get('input[aria-label="Search plugins"]').setValue('demo')
    await view.get('form[aria-label="Search plugins"]').trigger('submit')
    await vi.advanceTimersByTimeAsync(1000)
    expect(fetch.mock.lastCall?.[0].target).toMatchObject({
      case: 'publicGithub', value: { query: 'demo', expectedRevision: 7n },
    })
    expect(view.text()).toContain('Access denied')
    expect(search).not.toHaveBeenCalled()
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('lists public GitHub plugins on open, filters and pages locally and keeps search explicit', async () => {
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, githubListEnabled: true,
  }))
  const rows = Array.from({ length: 20 }, (_, index) => ({
    id: BigInt(index + 1), name: `org/repo-${index}`, description: 'fixture',
  }))
  const browse = vi.mocked(pluginClient.browseGithub).mockImplementation(request =>
    Promise.resolve(create(BrowseGithubResponseSchema, {
      results: create(SearchPluginsResponseSchema, request.query === 'target'
        ? { repositories: [{ id: 99n, name: 'org/target', description: 'target fixture' }] }
        : { repositories: rows, more: request.page === 0 }),
      loaded: 25, ageSeconds: 120, continuation: 'next',
    })))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    expect(browse.mock.calls[0]?.[0]).toEqual({ query: '', page: 0, refresh: false, continuation: '' })
    expect(view.text()).toContain('org/repo-0')
    expect(view.text()).toContain('25 repositories loaded')
    expect(view.text()).toContain('checked 2 minutes ago')
    expect(pluginClient.searchPlugins).not.toHaveBeenCalled()
    await view.get('input[aria-label="Filter loaded plugins"]').setValue('target')
    await flushPromises()
    expect(browse.mock.lastCall?.[0]).toMatchObject({ query: 'target', page: 0 })
    expect(view.text()).toContain('org/target')
    expect(pluginClient.searchPlugins).not.toHaveBeenCalled()
    await view.get('input[aria-label="Filter loaded plugins"]').setValue('')
    await flushPromises()
    await view.findAll('button').find(b => b.text() === 'Next results')?.trigger('click')
    await flushPromises()
    expect(browse.mock.lastCall?.[0]).toMatchObject({ query: '', page: 1 })
    await view.findAll('button').find(b => b.text() === 'Load more plugins')?.trigger('click')
    await flushPromises()
    expect(browse.mock.lastCall?.[0]).toMatchObject({ page: 0, continuation: 'next' })
    const search = view.get('form[aria-label="Search plugins"]')
    expect(search.get('button').attributes('disabled')).toBeDefined()
    await view.get('input[aria-label="Search plugins"]').setValue('demo')
    await search.trigger('submit')
    await flushPromises()
    expect(pluginClient.searchPlugins).toHaveBeenCalledWith({ query: 'demo', page: 0 }, expect.anything())
    expect(view.text()).toContain('Search results for “demo”')
    await view.findAll('button').find(b => b.text() === 'Back to available plugins')?.trigger('click')
    expect(view.text()).toContain('Showing all loaded plugins')
    expect(view.text()).toContain('org/repo-0')
  } finally {
    view.unmount()
  }
})

it('filters and pages named marketplace plugins locally, merges load more and preserves rows on errors', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true,
    instances: [{ id: 'forge', name: 'Engineering', provider: 'forgejo', baseUrl: 'https://forge.example', enabled: true, revision: 5n }],
  }))
  const rows = Array.from({ length: 21 }, (_, index) => ({
    id: BigInt(index + 1), name: `org/repo-${String(index).padStart(2, '0')}`, description: 'fixture',
  }))
  let calls = 0
  const fetch = vi.mocked(pluginClient.fetchPlugin).mockImplementation(() =>
    Promise.resolve(create(FetchPluginResponseSchema, { id: `job-${++calls}` })))
  vi.mocked(pluginClient.getPluginFetch).mockImplementation(({ id }) => {
    if (id === 'job-1') {
      return Promise.resolve(create(GetPluginFetchResponseSchema, {
        ready: true, more: true,
        search: { repositories: rows, more: true, partial: false, truncated: false },
      }))
    }
    if (id === 'job-2') {
      return Promise.resolve(create(GetPluginFetchResponseSchema, {
        ready: true, more: true,
        search: {
          repositories: [rows[0], { id: 22n, name: 'org/repo-21', description: 'fixture' }],
          more: true, partial: false, truncated: false,
        },
      }))
    }
    if (id === 'job-3') {
      return Promise.resolve(create(GetPluginFetchResponseSchema, { ready: true, error: 'Temporary failure' }))
    }
    return Promise.resolve(create(GetPluginFetchResponseSchema, {
      ready: true, more: false, search: { repositories: [], more: false, partial: false, truncated: false },
    }))
  })
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    await view.get('select').setValue('forge')
    await vi.advanceTimersByTimeAsync(1000)
    expect(view.text()).toContain('21 plugins loaded')
    expect(view.text()).toContain('org/repo-00')
    expect(view.text()).not.toContain('org/repo-20')
    expect(view.text()).toContain('Showing all loaded plugins · page 1')
    await view.get('input[aria-label="Filter loaded plugins"]').setValue('repo-20')
    expect(view.text()).toContain('org/repo-20')
    expect(view.text()).toContain('1 matching')
    const before = fetch.mock.calls.length
    await view.get('input[aria-label="Filter loaded plugins"]').setValue('')
    await view.findAll('button').find(b => b.text() === 'Next results')?.trigger('click')
    expect(view.text()).toContain('org/repo-20')
    expect(fetch).toHaveBeenCalledTimes(before)
    await view.findAll('button').find(b => b.text() === 'Previous results')?.trigger('click')
    await view.findAll('button').find(b => b.text() === 'Load more plugins')?.trigger('click')
    await vi.advanceTimersByTimeAsync(1000)
    expect(fetch.mock.lastCall?.[0].page).toBe(1)
    expect(view.text()).toContain('22 plugins loaded')
    await view.findAll('button').find(b => b.text() === 'Next results')?.trigger('click')
    expect(view.text()).toContain('org/repo-21')
    await view.findAll('button').find(b => b.text() === 'Load more plugins')?.trigger('click')
    await vi.advanceTimersByTimeAsync(1000)
    expect(view.text()).toContain('Temporary failure')
    expect(view.text()).toContain('org/repo-21')
    await vi.advanceTimersByTimeAsync(1000)
    await view.findAll('button').find(b => b.text() === 'Retry')?.trigger('click')
    await vi.advanceTimersByTimeAsync(1000)
    expect(fetch.mock.lastCall?.[0].page).toBe(2)
    expect(view.text()).not.toContain('Temporary failure')
    expect(view.text()).toContain('22 plugins loaded')
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('moves GitHub search and release token configuration to Marketplace instances', async () => {
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, githubCredentialId: 'search-binding', githubRevision: 4n,
    githubReleaseCredentialId: 'release-binding', githubReleaseRevision: 6n,
  }))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    expect(view.text()).not.toContain('Configure GitHub search')
    expect(view.text()).not.toContain('Configure GitHub releases')
    expect(view.text()).not.toContain('Authenticated · public only')
    await view.setProps({ modelValue: 'Marketplace instances' })
    await flushPromises()
    expect(view.text()).toContain('Search: Authenticated · public only (up to 30 searches/minute)')
    expect(view.text()).toContain('Releases: Authenticated · public releases (typically 5,000 requests/hour)')
    await view.findAll('button').find(b => b.text() === 'Configure GitHub search')?.trigger('click')
    expect(view.text()).toContain('GitHub API credential for public search only')
    await view.findAll('button').find(b => b.text() === 'Configure GitHub releases')?.trigger('click')
    expect(view.text()).toContain('GitHub API credential for public releases and downloads')
    expect(view.text()).not.toContain('GitHub API credential for public search only')
  } finally {
    view.unmount()
  }
})

it('shows the operator-disabled state for built-in listing while search still requires terms', async () => {
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, githubListEnabled: false, githubBrowseEnabled: false,
  }))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    expect(view.text()).toContain('Browsing public plugins is disabled by the operator.')
    expect(pluginClient.browseGithub).not.toHaveBeenCalled()
    expect(pluginClient.fetchPlugin).not.toHaveBeenCalled()
    await view.get('input[aria-label="Search plugins"]').setValue('demo')
    await view.get('form[aria-label="Search plugins"]').trigger('submit')
    await flushPromises()
    expect(pluginClient.searchPlugins).toHaveBeenCalledWith({ query: 'demo', page: 0 }, expect.anything())
  } finally {
    view.unmount()
  }
})

it('marks truncated lists and preserves rows while honoring retry guidance', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, githubListEnabled: true,
  }))
  const browse = vi.mocked(pluginClient.browseGithub)
    .mockResolvedValueOnce(create(BrowseGithubResponseSchema, {
      results: create(SearchPluginsResponseSchema, {
        repositories: [{ id: 1n, name: 'org/one' }], partial: true, truncated: true,
      }),
      loaded: 1000, ageSeconds: 0, continuation: '',
    }))
    .mockRejectedValueOnce(new ConnectError('Limited', Code.ResourceExhausted, {
      'retry-after': '5', 'x-ratelimit-remaining': '0',
    }))
    .mockResolvedValueOnce(create(BrowseGithubResponseSchema, {
      results: create(SearchPluginsResponseSchema, { repositories: [{ id: 1n, name: 'org/one' }] }),
      loaded: 1, ageSeconds: 0, continuation: '',
    }))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    expect(view.text()).toContain('Only the first 10 pages')
    expect(view.text()).toContain('org/one')
    await view.findAll('button').find(b => b.text() === 'Refresh list')?.trigger('click')
    await flushPromises()
    expect(view.text()).toContain('Limited')
    expect(view.text()).toContain('org/one')
    expect(view.text()).toContain('Retry loading plugins in 5s')
    const refresh = view.findAll('button').find(b => b.text() === 'Refresh list')
    expect(refresh?.attributes('disabled')).toBeDefined()
    await vi.advanceTimersByTimeAsync(6000)
    expect(view.text()).not.toContain('Retry loading plugins')
    await view.findAll('button').find(b => b.text() === 'Retry')?.trigger('click')
    await flushPromises()
    expect(browse).toHaveBeenCalledTimes(3)
    expect(view.text()).not.toContain('Limited')
    expect(view.text()).not.toContain('Only the first 10 pages')
  } finally {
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
    discoveryEnabled: true, githubListEnabled: !provider,
    instances: [{ id: 'forge', name: 'Engineering', provider, baseUrl, enabled: true, revision: 3n }],
  }))
  const search = create(SearchPluginsResponseSchema, { repositories: [{ name, installed: name.endsWith('first') }] })
  vi.mocked(pluginClient.browseGithub).mockResolvedValue(create(BrowseGithubResponseSchema, {
    results: search, loaded: 1, ageSeconds: 0, continuation: '',
  }))
  vi.mocked(pluginClient.searchPlugins).mockResolvedValue(search)
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'query' }))
  vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, { ready: true, search }))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Marketplace' } })
  try {
    await flushPromises()
    if (provider) {
      await view.get('select').setValue('forge')
      await vi.advanceTimersByTimeAsync(1000)
    }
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

it('drops late list results and binds repository selection to the selected instance revision', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true,
    instances: ['one', 'two'].map(id => ({
      id, name: id === 'one' ? 'Official host' : 'GitHub', provider: 'forgejo', enabled: true,
      baseUrl: id === 'one' ? 'https://codeberg.org' : 'https://two.example', revision: 3n,
    })),
  }))
  let calls = 0
  const fetch = vi.mocked(pluginClient.fetchPlugin).mockImplementation(() =>
    Promise.resolve(create(FetchPluginResponseSchema, { id: `job-${++calls}` })))
  const status = vi.mocked(pluginClient.getPluginFetch)
  const reply = (name: string) => create(GetPluginFetchResponseSchema, {
    ready: true, search: { repositories: [{ id: 42n, name }] },
  })
  status.mockImplementation(({ id }) => {
    if (id === 'job-1') {
      return new Promise<GetPluginFetchResponse>(resolve => {
        setTimeout(() => resolve(reply('wormation/old')), 2500)
      })
    }
    return Promise.resolve(reply('wormation/repo'))
  })
  const view = mount(PluginMarketplace, {
    props: { installed: [], modelValue: 'Marketplace' },
    global: { stubs: { SegmentedControl: true } },
  })
  try {
    await flushPromises()
    await view.get('select').setValue('one')
    await view.get('select').setValue('two')
    await vi.advanceTimersByTimeAsync(1000)
    expect(view.get('a').attributes('href')).toBe('https://two.example/wormation/repo')
    expect(view.text()).toContain('Source: GitHub · Forgejo · two.example')
    expect(view.text()).toContain('Not installed')
    expect(view.text()).not.toContain('Official:')
    await vi.advanceTimersByTimeAsync(2500)
    expect(view.text()).not.toContain('wormation/old')
    expect(view.text()).toContain('wormation/repo')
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

it('hands a duplicate to the source review without offering installation', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    sources: [{ id: 'private', name: 'Private' }],
  }))
  vi.mocked(pluginClient.getPluginFetch)
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, {
      ready: true, releases: [{ package: 'example', tag: 'v1.0.0' }],
    }))
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, {
      ready: true, preview: { package: 'example', version: '1.0.0', origin: { sourceId: 'private' } },
      comparison: { installation: 'installed', disposition: PluginDisposition.LINKABLE },
    }))
  const view = mount(PluginMarketplace, { props: { installed: [], modelValue: 'Private sources' } })
  try {
    await flushPromises()
    await view.findAll('button').find(b => b.text() === 'Refresh versions')?.trigger('click')
    await vi.advanceTimersByTimeAsync(1000)
    await view.findAll('button').find(b => b.text() === 'Preview')?.trigger('click')
    await vi.advanceTimersByTimeAsync(1000)
    expect(view.emitted('existing')).toMatchObject([[{ id: 'job', data: { comparison: { installation: 'installed' } } }]])
    expect(view.text()).not.toContain('Install version')
    expect(pluginClient.searchPlugins).not.toHaveBeenCalled()
    expect(pluginClient.browseGithub).not.toHaveBeenCalled()
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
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
