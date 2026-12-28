import { create } from '@bufbuild/protobuf'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { beforeEach, expect, it, vi } from 'vitest'
import { flowClient, pluginClient } from '@/api/client'
import { ListNodeTypesResponseSchema } from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'
import {
  FetchPluginResponseSchema, GetCuratedImageResponseSchema, GetPluginFetchResponseSchema, InstallPluginResponseSchema,
  LinkPluginSourceResponseSchema, ListCuratedPluginsResponseSchema, ListPluginsResponseSchema, ListPluginSourcesResponseSchema, PluginDisposition, PluginQuality,
  PluginOriginSchema, PluginVersionSchema, QualityCheckStatus, SearchPluginsResponseSchema, type PluginVersion,
} from '@/gen/wormation/v1/plugin_pb'
import PluginsView from '@/views/PluginsView.vue'

vi.mock('@/api/client', () => ({
  flowClient: { listNodeTypes: vi.fn() },
  credentialClient: { listCredentials: vi.fn() },
  errorMessage: (error: Error) => error.message,
  pluginClient: {
    listPlugins: vi.fn(), listPluginSources: vi.fn(), listCuratedPlugins: vi.fn(), getCuratedImage: vi.fn(),
    fetchPlugin: vi.fn(), getPluginFetch: vi.fn(), installPlugin: vi.fn(), linkPluginSource: vi.fn(), setPluginActivation: vi.fn(),
    listPluginCredentials: vi.fn(async () => ({ candidates: [] })), searchPlugins: vi.fn(),
    browseGithub: vi.fn(async () => ({ results: { repositories: [] } })),
  },
}))

const digest = 'ab'.repeat(32)
const rules = [
  { id: 'tested', level: PluginQuality.BRONZE, title: 'Passed the release test' },
  { id: 'ci', level: PluginQuality.SILVER, title: 'Has automated tests' },
]
const base = { category: 'content', tag: 'v1.2.0', testedDate: '2026-12-25', testedWormation: '0.65.0', bundleSha256: digest }
function catalog() {
  return create(ListCuratedPluginsResponseSchema, {
    generation: 4n, rules,
    plugins: [
      { ...base, package: 'notes', name: 'Notes', summary: 'Write notes', repository: 'wormation/plugin-notes', repositoryId: 7n,
        quality: PluginQuality.SILVER, requires: ['accounts'],
        checks: [{ rule: 'tested', status: QualityCheckStatus.DONE }, { rule: 'ci', status: QualityCheckStatus.EXEMPT, note: 'Data only' }],
        screenshots: [
          { sha256: 'f1', thumbnailSha256: 't1', alt: 'Notes node', caption: 'Create a note', release: 'v1.2.0' },
          { sha256: 'f2', thumbnailSha256: 't2', alt: 'Notes flow', release: 'v1.1.0' },
        ] },
      { ...base, package: 'accounts', name: 'Accounts', summary: 'Shared accounts', category: 'other', repository: 'wormation/accounts',
        repositoryId: 8n, quality: PluginQuality.BRONZE, credentialProvider: true },
    ],
  })
}
function version(name: string, id: bigint, extra: Partial<PluginVersion> = {}) {
  return create(PluginVersionSchema, {
    package: name, version: '1.2.0', installation: name, kinds: [`${name}.node`], requestedHosts: ['api.example.com'],
    origin: { repositoryId: id, repository: `wormation/${name}`, bundleDigest: digest }, ...extra,
  } as Parameters<typeof create<typeof PluginVersionSchema>>[1])
}
let installed: PluginVersion[]
beforeEach(() => {
  vi.clearAllMocks()
  installed = []
  URL.createObjectURL = vi.fn(() => 'blob:fixture')
  URL.revokeObjectURL = vi.fn()
  vi.mocked(flowClient.listNodeTypes).mockResolvedValue(create(ListNodeTypesResponseSchema))
  vi.mocked(pluginClient.listPlugins).mockImplementation(() => Promise.resolve(create(ListPluginsResponseSchema, { plugins: installed, supportsSourceLink: true })))
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    curatedEnabled: true, discoveryEnabled: true, githubListEnabled: true,
  }))
  vi.mocked(pluginClient.listCuratedPlugins).mockImplementation(() => Promise.resolve(catalog()))
  vi.mocked(pluginClient.getCuratedImage).mockResolvedValue(create(GetCuratedImageResponseSchema, { data: new Uint8Array([1]) }))
})
async function open(tab = 'Plugin catalog') {
  const view = mount(PluginsView, { global: { plugins: [createPinia()] }, attachTo: document.body })
  await flushPromises()
  await view.get(`button[aria-label="${tab}"]`).trigger('click')
  await flushPromises()
  return view
}
const dialog = () => document.querySelector('[role=dialog]')
const button = (name: string) => Array.from(document.querySelectorAll<HTMLButtonElement>('[role=dialog] button'))
  .find(item => item.textContent?.trim() === name)

it('shows quality, filters locally and loads only thumbnails in the list', async () => {
  const view = await open()
  try {
    const cards = () => view.findAll('[aria-label="Tested plugins"] > li')
    expect(cards().map(card => card.get('h3').text())).toEqual(['Accounts', 'Notes'])
    expect(cards()[1]?.text()).toContain('Quality: Silver')
    expect(vi.mocked(pluginClient.getCuratedImage).mock.calls.map(([request]) => request.sha256)).toEqual(['t1'])
    await view.get('input[aria-label="Find a tested plugin"]').setValue('WRITE notes')
    expect(cards()).toHaveLength(1)
    await view.get('input[aria-label="Find a tested plugin"]').setValue('missing')
    expect(view.text()).toContain('No tested plugin matches')
    expect(pluginClient.listCuratedPlugins).toHaveBeenCalledTimes(1)
  } finally {
    view.unmount()
  }
})

it('opens the gallery and the quality results in the details', async () => {
  const view = await open()
  try {
    await view.findAll('h3 button').find(item => item.text() === 'Notes')?.trigger('click')
    await flushPromises()
    expect(dialog()?.textContent).toContain('Passed the release test')
    expect(dialog()?.textContent).toContain('Not applicable:')
    expect(dialog()?.textContent).toContain('Data only')
    expect(dialog()?.textContent).toContain('Also installs Accounts')
    expect(dialog()?.textContent).toContain('Create a note')
    document.querySelector<HTMLButtonElement>('[aria-label="Next screenshot"]')?.click()
    await flushPromises()
    expect(dialog()?.textContent).toContain('Notes flow')
    expect(dialog()?.textContent).toContain('Shows v1.1.0')
    expect(vi.mocked(pluginClient.getCuratedImage).mock.calls.map(([request]) => request.sha256)).toContain('f2')
    document.querySelector<HTMLButtonElement>('[aria-label^="Enlarge screenshot 2"]')?.click()
    await flushPromises()
    const viewer = () => Array.from(document.querySelectorAll('[role=dialog]')).at(-1)
    expect(viewer()?.textContent).toContain('screenshot 2 of 2')
    viewer()?.querySelector('button')?.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }))
    await flushPromises()
    expect(viewer()?.textContent).toContain('screenshot 1 of 2')
  } finally {
    view.unmount()
  }
})

it('installs a provider and the plugin with one click and asks for access before enabling', async () => {
  vi.useFakeTimers()
  vi.mocked(pluginClient.fetchPlugin).mockImplementation(({ target }) => Promise.resolve(create(FetchPluginResponseSchema, {
    id: target?.case === 'curated' ? target.value.package ?? '' : '',
  })))
  vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, { ready: true }))
  vi.mocked(pluginClient.installPlugin).mockImplementation(({ previewId }) => {
    const plugin = version(previewId ?? '', previewId === 'notes' ? 7n : 8n, { credentialProvider: previewId === 'accounts' })
    installed.push(plugin)
    return Promise.resolve(create(InstallPluginResponseSchema, { plugin }))
  })
  const view = await open()
  try {
    await view.get('button[aria-label="Install Notes v1.2.0"]').trigger('click')
    expect(dialog()?.textContent).toContain('Installing Notes')
    for (let i = 0; i < 4; i++) {
      await vi.advanceTimersByTimeAsync(1000)
      await flushPromises()
    }
    expect(vi.mocked(pluginClient.fetchPlugin).mock.calls.map(([request]) => request.target)).toMatchObject([
      { case: 'curated', value: { package: 'accounts', generation: 4n } },
      { case: 'curated', value: { package: 'notes', generation: 4n } },
    ])
    expect(pluginClient.setPluginActivation).not.toHaveBeenCalled()
    expect(dialog()?.textContent).toContain('accounts 1.2.0')
    button('Not now')?.click()
    await flushPromises()
    await vi.advanceTimersByTimeAsync(500)
    expect(dialog()?.textContent).toContain('Enable notes 1.2.0?')
    const host = () => document.querySelector<HTMLInputElement>('[role=dialog] input[type=checkbox]')
    expect(host()?.checked).toBe(false)
    host()?.click()
    await flushPromises()
    expect(host()?.checked).toBe(true)
    button('Enable')?.click()
    await flushPromises()
    expect(vi.mocked(pluginClient.setPluginActivation).mock.lastCall?.[0]).toMatchObject({
      package: 'notes', enabled: true, hosts: ['api.example.com'],
    })
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('stops at a mismatch and asks before replacing a package from another source', async () => {
  vi.useFakeTimers()
  installed = [version('accounts', 8n)]
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'notes' }))
  vi.mocked(pluginClient.getPluginFetch)
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, { ready: true, error: 'This release no longer matches the tested file.' }))
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, { ready: true, sourceChange: true }))
  vi.mocked(pluginClient.installPlugin).mockResolvedValue(create(InstallPluginResponseSchema, { plugin: version('notes', 7n) }))
  const view = await open()
  try {
    await view.get('button[aria-label="Install Notes v1.2.0"]').trigger('click')
    await vi.advanceTimersByTimeAsync(1000)
    expect(dialog()?.textContent).toContain('no longer matches the tested file')
    button('Try again')?.click()
    await vi.advanceTimersByTimeAsync(1000)
    expect(pluginClient.installPlugin).not.toHaveBeenCalled()
    button('Install from this source')?.click()
    await flushPromises()
    expect(vi.mocked(pluginClient.installPlugin).mock.lastCall?.[0]).toEqual({ previewId: 'notes', acceptSourceChange: true })
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it.each(['Installed', 'Plugin catalog'])('links from %s only after explicit review and acknowledgement', async tab => {
  vi.useFakeTimers()
  installed = [version('notes', 7n, { origin: undefined, nodeCount: 12n, flowCount: 10n })]
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'preview' }))
  vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, {
    ready: true, sourceChange: true, preview: version('notes', 7n),
    comparison: { installation: 'notes', disposition: PluginDisposition.LINKABLE,
      checks: [{ label: 'Canonical manifest', passed: true }],
      conflictingSources: [{ repository: 'another/notes', tag: 'v1.0.0' }] },
  }))
  vi.mocked(pluginClient.linkPluginSource).mockImplementation(async () => {
    const plugin = version('notes', 7n)
    installed = [plugin]
    return create(LinkPluginSourceResponseSchema, { plugin })
  })
  const view = await open(tab)
  try {
    if (tab === 'Installed') {
      await view.findAll('button').find(b => b.text() === 'Link to Marketplace')?.trigger('click')
      expect(pluginClient.fetchPlugin).not.toHaveBeenCalled()
      expect(dialog()?.textContent).toContain('Checks the tested bundle digest')
      button('Verify release')?.click()
    } else {
      await view.get('button[aria-label="Install Notes v1.2.0"]').trigger('click')
    }
    await vi.advanceTimersByTimeAsync(1500)
    await flushPromises()
    if (tab === 'Plugin catalog') {
      expect(button('Link source')).toBeUndefined()
      button('Link existing installation')?.click()
      await flushPromises()
    }
    expect(dialog()?.textContent).toContain('12 nodes in 10 flows')
    expect(dialog()?.textContent).toContain('another/notes')
    expect(button('Link source')?.disabled).toBe(true)
    expect(pluginClient.linkPluginSource).not.toHaveBeenCalled()
    dialog()?.querySelector<HTMLInputElement>('input[type=checkbox]')?.click()
    await flushPromises()
    button('Link source')?.click()
    await flushPromises()
    expect(pluginClient.fetchPlugin).toHaveBeenCalledTimes(1)
    expect(vi.mocked(pluginClient.fetchPlugin).mock.calls[0]?.[0].target).toMatchObject({
      case: 'curated', value: { package: 'notes', generation: 4n },
    })
    expect(pluginClient.linkPluginSource).toHaveBeenCalledWith({
      previewId: 'preview', expectedInstallation: 'notes', acceptSourceChange: true,
    }, expect.anything())
    expect(pluginClient.installPlugin).not.toHaveBeenCalled()
    expect(pluginClient.setPluginActivation).not.toHaveBeenCalled()
    expect(view.find('button[aria-label^="Check for updates"]').exists()).toBe(true)
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('uses a different catalog tag only to locate the repository and blocks missing evidence', async () => {
  vi.useFakeTimers()
  installed = [version('accounts', 8n, { version: '1.0.0', origin: undefined, credentialProvider: true })]
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'job' }))
  vi.mocked(pluginClient.getPluginFetch)
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, { ready: true, releases: [
      { package: 'accounts', tag: 'v1.2.0' }, { package: 'accounts', tag: 'v1.0.0' },
    ] }))
    .mockResolvedValueOnce(create(GetPluginFetchResponseSchema, {
      ready: true, preview: version('accounts', 8n, { version: '1.0.0' }),
      comparison: { installation: 'accounts', disposition: PluginDisposition.BLOCKED,
        checks: [{ label: 'Canonical manifest', reason: 'Installed manifest hash unavailable' }] },
    }))
  const view = await open('Installed')
  try {
    await view.findAll('button').find(b => b.text() === 'Link to Marketplace')?.trigger('click')
    button('Verify release')?.click()
    await vi.advanceTimersByTimeAsync(2500)
    expect(vi.mocked(pluginClient.fetchPlugin).mock.calls.map(([r]) => r.target)).toMatchObject([
      { case: 'github', value: { id: 8n } }, { case: 'preview', value: { listingId: 'job', index: 1 } },
    ])
    expect(dialog()?.textContent).toContain('Installed manifest hash unavailable')
    expect(button('Link source')).toBeUndefined()
    button('Change source')?.click()
    await flushPromises()
    expect(dialog()?.textContent).not.toContain('Installed manifest hash unavailable')
    expect(pluginClient.searchPlugins).not.toHaveBeenCalled()
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('reloads after an uncertain link result and never replays the preview', async () => {
  vi.useFakeTimers()
  installed = [version('accounts', 8n, { origin: undefined, credentialProvider: true })]
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'preview' }))
  vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, {
    ready: true, preview: version('accounts', 8n),
    comparison: { installation: 'accounts', disposition: PluginDisposition.LINKABLE,
      checks: [{ label: 'Provider contract digest', passed: true }] },
  }))
  vi.mocked(pluginClient.linkPluginSource).mockImplementationOnce(async () => {
    installed = [version('accounts', 8n, { credentialProvider: true })]
    throw new Error('Connection closed')
  })
  const view = await open('Installed')
  try {
    await view.findAll('button').find(b => b.text() === 'Link to Marketplace')?.trigger('click')
    button('Verify release')?.click()
    await vi.advanceTimersByTimeAsync(1500)
    button('Link source')?.click()
    await flushPromises()
    expect(dialog()?.textContent).toContain('Check the refreshed Installed list')
    expect(button('Link source')).toBeUndefined()
    expect(view.find('button[aria-label^="Check for updates"]').exists()).toBe(true)
    expect(pluginClient.linkPluginSource).toHaveBeenCalledTimes(1)
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('hides linking when the server does not advertise support', async () => {
  installed = [version('notes', 7n, { origin: undefined })]
  vi.mocked(pluginClient.listPlugins).mockResolvedValueOnce(create(ListPluginsResponseSchema, { plugins: installed }))
  const view = await open('Installed')
  try {
    expect(view.text()).toContain('Uploaded package')
    expect(view.text()).not.toContain('Link to Marketplace')
  } finally {
    view.unmount()
  }
})

it('drops an in-flight verification when the active tenant changes', async () => {
  vi.useFakeTimers()
  installed = [version('notes', 7n, { origin: undefined })]
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'preview' }))
  const view = await open('Installed')
  try {
    await view.findAll('button').find(b => b.text() === 'Link to Marketplace')?.trigger('click')
    button('Verify release')?.click()
    await flushPromises()
    expect(pluginClient.fetchPlugin).toHaveBeenCalledOnce()
    useAuthStore().switchingTenant = 'other'
    await vi.advanceTimersByTimeAsync(1500)
    expect(dialog()).toBeNull()
    expect(pluginClient.getPluginFetch).not.toHaveBeenCalled()
    expect(pluginClient.linkPluginSource).not.toHaveBeenCalled()
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('shows both release identities on catalog drift and never offers to overwrite', async () => {
  vi.useFakeTimers()
  const recorded = create(PluginOriginSchema, { repository: 'original/notes', tag: 'v1.2.0', bundleDigest: 'old' })
  installed = [version('notes', 7n, { origin: recorded })]
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'preview' }))
  vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, {
    ready: true, preview: version('notes', 7n),
    comparison: { installation: 'notes', disposition: PluginDisposition.DRIFT, recorded },
  }))
  const view = await open()
  try {
    await view.get('button[aria-label="Install Notes v1.2.0"]').trigger('click')
    await vi.advanceTimersByTimeAsync(1500)
    expect(dialog()?.textContent).toContain('original/notes')
    expect(dialog()?.textContent).toContain('wormation/notes')
    expect(dialog()?.textContent).toContain('cannot overwrite')
    expect(button('Link source')).toBeUndefined()
    expect(button('Link existing installation')).toBeUndefined()
    expect(pluginClient.installPlugin).not.toHaveBeenCalled()
  } finally {
    view.unmount()
    vi.useRealTimers()
  }
})

it('rates only the exact tested bundle and offers it on older versions', async () => {
  installed = [
    version('notes', 7n),
    version('accounts', 8n, { version: '1.0.0' }),
    version('unknown', 9n),
  ]
  const view = await open('Installed')
  try {
    const cards = view.findAll('li').filter(item => item.find('h2').exists())
    expect(cards[0]?.text()).toContain('Quality: Silver')
    expect(cards[1]?.text()).toContain('This version is not rated')
    expect(cards[1]?.text()).toContain('Install tested v1.2.0')
    expect(cards[2]?.text()).toContain('Not rated')
  } finally {
    view.unmount()
  }
})

it('keeps the list when a refresh fails and explains a missing one', async () => {
  vi.mocked(pluginClient.listCuratedPlugins).mockRejectedValueOnce(new Error('Curated list unavailable.'))
  const view = await open()
  try {
    expect(view.text()).toContain('Curated list unavailable.')
    const press = async (name: string) => {
      await view.findAll('button').find(item => item.text() === name)?.trigger('click')
      await flushPromises()
    }
    await press('Retry')
    expect(view.text()).toContain('2 of 2 plugins')
    vi.mocked(pluginClient.listCuratedPlugins).mockRejectedValueOnce(new Error('offline'))
    await press('Refresh list')
    expect(view.text()).toContain('Could not refresh the list')
    expect(view.text()).toContain('2 of 2 plugins')
  } finally {
    view.unmount()
  }
})

it('marks the tested release in the version list', async () => {
  vi.mocked(pluginClient.fetchPlugin).mockResolvedValue(create(FetchPluginResponseSchema, { id: 'versions' }))
  vi.mocked(pluginClient.getPluginFetch).mockResolvedValue(create(GetPluginFetchResponseSchema, {
    ready: true, releases: [{ package: 'notes', tag: 'v1.3.0' }, { package: 'notes', tag: 'v1.2.0' }],
  }))
  const view = await open()
  try {
    await view.findAll('h3 button').find(item => item.text() === 'Notes')?.trigger('click')
    await flushPromises()
    button('All versions')?.click()
    await vi.waitFor(() => { expect(view.text()).toContain('v1.3.0') }, 4000)
    const row = (tag: string) => view.findAll('span').find(item => item.text().startsWith(`notes ${tag}`))?.text()
    expect(row('v1.2.0')).toContain('Tested')
    expect(row('v1.2.0')).toContain('Silver')
    expect(row('v1.3.0')).not.toContain('Tested')
  } finally {
    view.unmount()
  }
})

it('offers the community marketplace after the tested plugins and continues a search there', async () => {
  vi.mocked(pluginClient.searchPlugins).mockResolvedValue(create(SearchPluginsResponseSchema, {}))
  const view = await open()
  try {
    const sections = view.get('[aria-label="Plugin sections"]').findAll('button').map(item => item.attributes('aria-label'))
    expect(sections).toEqual(['Installed', 'Plugin catalog'])
    expect(view.text()).toContain('Browse community marketplace')
    await view.get('input[aria-label="Find a tested plugin"]').setValue('weather')
    await view.findAll('button').find(item => item.text().includes('for “weather”'))?.trigger('click')
    await flushPromises()
    expect(pluginClient.searchPlugins).toHaveBeenCalledWith({ query: 'weather', page: 0 }, expect.anything())
    expect(view.get('button[aria-label^="More plugin sections"]').text()).toBe('Community marketplace')
  } finally {
    view.unmount()
  }
})

it('keeps the community marketplace in view when the catalog is disabled', async () => {
  vi.mocked(pluginClient.listPluginSources).mockResolvedValue(create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, githubListEnabled: true,
  }))
  const view = await open('Community marketplace')
  try {
    expect(view.text()).toContain('Anyone can publish here')
    expect(view.text()).not.toContain('Plugin catalog')
  } finally {
    view.unmount()
  }
})
