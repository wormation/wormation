import { create } from '@bufbuild/protobuf'
import { nextTick, ref } from 'vue'
import { afterEach, expect, it, vi } from 'vitest'
import { pluginClient } from '@/api/client'
import {
  FetchPluginResponseSchema, GetPluginFetchResponseSchema, ListPluginSourcesResponseSchema,
  PluginVersionSchema, type GetPluginFetchResponse,
} from '@/gen/wormation/v1/plugin_pb'
import { upgradeTargets, usePluginUpdates } from './usePluginUpdates'

vi.mock('@/api/client', () => ({ pluginClient: { fetchPlugin: vi.fn(), getPluginFetch: vi.fn() } }))
const fetch = vi.mocked(pluginClient.fetchPlugin)
const status = vi.mocked(pluginClient.getPluginFetch)
const upload = (version: string) => create(PluginVersionSchema, { package: 'demo', version })
const repo = (version: string, instanceId = 'a', prerelease = false) => create(PluginVersionSchema, {
  package: 'demo', version, origin: { instanceId, repository: 'org/demo', repositoryId: 5n, prerelease },
})
const release = (tag: string, more = false) => create(GetPluginFetchResponseSchema, {
  ready: true, more, releases: [{ package: 'demo', tag }, { package: 'other', tag: 'v99.0.0' },
    { package: 'demo', tag: 'v4.0.0-beta' }, { package: 'demo', tag: 'v09.0.0' }],
})
function setup() {
  vi.useFakeTimers()
  fetch.mockResolvedValue(create(FetchPluginResponseSchema, { id: 'listing' }))
  const rows = ref<ReturnType<typeof upload>[]>([])
  const tab = ref('Installed')
  const { catalog, evidence } = usePluginUpdates(rows, tab)
  catalog.value = create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, sources: [{ id: 'private' }],
    instances: ['a', 'b'].map(id => ({ id, revision: 3n, enabled: true })),
  })
  return { rows, tab, evidence }
}
afterEach(() => {
  vi.useRealTimers()
  vi.resetAllMocks()
})

it('opens Installed twice for ten GitHub origins without a job and scopes dated evidence', async () => {
  vi.useFakeTimers()
  const rows = ref(Array.from({ length: 10 }, (_, i) => create(PluginVersionSchema, {
    package: 'demo', version: '1.0.0', origin: {
      instanceId: i % 2 ? 'named' : '', repositoryId: BigInt(i + 1), repository: `org/demo${i}`,
    },
  })))
  const tab = ref('Installed')
  const { catalog, evidence } = usePluginUpdates(rows, tab)
  const settings = create(ListPluginSourcesResponseSchema, {
    discoveryEnabled: true, instances: [{ id: 'named', provider: 'github', enabled: true }],
    githubUpdates: [{
      package: 'demo', stable: '1.1.0', overall: '2.0.0-beta', repositoryId: 1n, repository: 'org/demo0',
      checkedEpoch: BigInt(Math.floor(Date.now() / 1000)), incomplete: true,
    }],
  })
  catalog.value = settings
  await nextTick()
  tab.value = 'Marketplace'
  await nextTick()
  tab.value = 'Installed'
  rows.value = [...rows.value]
  await nextTick()
  expect(fetch).not.toHaveBeenCalled()
  const [first, named] = rows.value
  if (!first || !named) throw new Error('Missing installed GitHub fixtures')
  expect(evidence(first).reasons).toBe('1.1.0 available')
  expect(evidence(first).warning).toContain('Incomplete · Last checked')
  expect(evidence(named).warning).toBe('Not checked')
  catalog.value = create(ListPluginSourcesResponseSchema, { ...settings, githubReleaseCredentialId: 'new' })
  expect(evidence(first).reasons).toBe('')
  catalog.value = settings
  expect(evidence(first).reasons).toBe('1.1.0 available')
  vi.advanceTimersByTime(48 * 3600_000)
  expect(evidence(first).warning).toBe('Not checked')
})

it('offers only newer node releases in SemVer order and marks prereleases for explicit selection', () => {
  const targets = upgradeTargets(upload('1.9.0'), [
    upload('1.10.0'), upload('1.9.0+build'), upload('1.8.0'), upload('2.0.0-rc.3'), upload('2.0.0-rc.11'),
    repo('3.0.0', 'a', true),
    create(PluginVersionSchema, { package: 'demo', version: '4.0.0', credentialProvider: true }),
    create(PluginVersionSchema, { package: 'another', version: '4.0.0' }),
  ])
  expect(targets.map(t => [t.plugin.version, t.stable])).toEqual([
    ['3.0.0', false], ['2.0.0-rc.11', false], ['2.0.0-rc.3', false], ['1.10.0', true],
  ])
})

it('counts disabled uploads by precedence, ignores build metadata and recomputes on removal', async () => {
  const { rows, evidence } = setup()
  const first = upload('1.0.0-rc.2')
  rows.value = [first, upload('1.0.0-rc.10')]
  expect(evidence(first).reasons).toBe('1.0.0-rc.10 installed')
  rows.value = [first, upload('1.0.0+build')]
  expect(evidence(first).reasons).toBe('1.0.0+build installed')
  expect(evidence(upload('1.0.0+other')).reasons).toBe('')
  rows.value = [first]
  await nextTick()
  expect(evidence(first).reasons).toBe('')
  expect(fetch).not.toHaveBeenCalled()
})

it('shares pages, isolates instances and private sources, and limits concurrency to two', async () => {
  const { rows, evidence } = setup()
  const old = repo('1.9.0')
  const newer = repo('1.10.0')
  const other = repo('1.9.0', 'b')
  const git = create(PluginVersionSchema, { package: 'demo', version: '1.10.0', origin: { sourceId: 'private' } })
  status.mockResolvedValueOnce(release('v1.10.0', true)).mockResolvedValueOnce(release('v1.10.0+meta'))
    .mockResolvedValueOnce(release('v2.0.0')).mockResolvedValueOnce(release('v3.0.0'))
  rows.value = [old, newer, other, git]
  await nextTick()
  expect(fetch).toHaveBeenCalledTimes(2)
  expect(evidence(old).reasons).toBe('1.10.0 installed')
  expect(evidence(newer).reasons).toBe('')
  await vi.advanceTimersByTimeAsync(2100)
  expect(fetch.mock.calls.map(([r]) => [r.target?.case, r.page, r.prerelease])).toEqual([
    ['marketplace', 0, false], ['marketplace', 0, false], ['marketplace', 1, false], ['sourceId', 0, false],
  ])
  expect(evidence(old).reasons).toBe('1.10.0 installed · 2.0.0 available')
  expect(evidence(newer).reasons).toBe('2.0.0 available')
  expect(evidence(other).reasons).toBe('1.10.0 installed')
  expect(evidence(git).reasons).toBe('3.0.0 available')
})

it('shares a listing but only offers forge-marked prereleases to prerelease installs', async () => {
  const { rows, evidence } = setup()
  const preview = repo('0.1.0', 'a', true)
  const stable = repo('0.0.9')
  status.mockResolvedValue(create(GetPluginFetchResponseSchema, {
    ready: true, releases: [
      { package: 'demo', tag: 'v0.1.1', prerelease: true },
      { package: 'demo', tag: 'v0.0.10' },
    ],
  }))
  rows.value = [preview, stable]
  await vi.advanceTimersByTimeAsync(1100)
  expect(fetch).toHaveBeenCalledTimes(1)
  expect(fetch.mock.calls[0]?.[0].prerelease).toBe(true)
  expect(evidence(preview).reasons).toBe('0.1.1 available')
  expect(evidence(stable).reasons).toBe('0.1.0 installed · 0.0.10 available')
})

it('retains local evidence on timeout, retries and ignores late jobs after a tenant reset', async () => {
  const { rows, evidence, tab } = setup()
  const old = repo('1.9.0')
  rows.value = [old, upload('1.10.0')]
  status.mockResolvedValue(create(GetPluginFetchResponseSchema))
  await vi.advanceTimersByTimeAsync(101000)
  expect(evidence(old)).toEqual({ reasons: '1.10.0 installed', warning: 'Update check unavailable' })
  tab.value = 'Marketplace'
  await nextTick()
  status.mockResolvedValueOnce(release('v2.0.0', true)).mockRejectedValueOnce(new Error('offline'))
  tab.value = 'Installed'
  await vi.advanceTimersByTimeAsync(2100)
  expect(evidence(old)).toEqual({ reasons: '1.10.0 installed · 2.0.0 available', warning: 'Incomplete' })
  let finish: (reply: GetPluginFetchResponse) => void = () => { throw new Error('Expected pending job') }
  status.mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
  rows.value = [old]
  await vi.advanceTimersByTimeAsync(1100)
  rows.value = []
  await nextTick()
  rows.value = [repo('1.9.0')]
  status.mockResolvedValueOnce(release('v1.9.1'))
  await vi.advanceTimersByTimeAsync(1100)
  finish(release('v9.0.0'))
  await vi.advanceTimersByTimeAsync(0)
  expect(evidence(old).reasons).toBe('1.9.1 available')
})
