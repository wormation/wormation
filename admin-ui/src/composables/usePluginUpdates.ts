import { computed, ref, shallowRef, watch, type Ref } from 'vue'
import type { GithubUpdate, ListPluginSourcesResponse, PluginOrigin, PluginVersion } from '@/gen/wormation/v1/plugin_pb'
import { originTarget, pollPlugin } from '@/lib/pluginFetch'

// Keep numeric identifiers as strings: SemVer does not limit them to JS safe integers.
function parse(text: string) {
  const match = /^(\d+)\.(\d+)\.(\d+)(?:-([a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*))?(?:\+[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*)?$/.exec(text)
  if (!match) return
  const core = match.slice(1, 4)
  const pre = match[4]?.split('.') ?? []
  if ([...core, ...pre].some(id => /^0\d+$/.test(id))) return
  return { text, core, pre }
}
type Version = NonNullable<ReturnType<typeof parse>>
type Maxima = Map<string, Version>

function compare(a: Version, b: Version): number {
  if (a.core.join('.') === b.core.join('.') && (!a.pre.length || !b.pre.length)) return b.pre.length - a.pre.length
  const left = [...a.core, ...a.pre]
  const right = [...b.core, ...b.pre]
  for (const [i, x] of left.entries()) {
    const y = right[i]
    if (y === undefined) return 1
    if (x === y) continue
    const numeric = /^\d+$/.test(x)
    if (numeric !== /^\d+$/.test(y)) return numeric ? -1 : 1
    if (numeric && x.length !== y.length) return x.length - y.length
    return x < y ? -1 : 1
  }
  return left.length - right.length
}

/** Whether `version` is a later SemVer release than `other`. */
export function isNewer(version: string, other: string) {
  const [a, b] = [parse(version), parse(other)]
  return !!a && !!b && compare(a, b) > 0
}

export function upgradeTargets(source: PluginVersion, installed: PluginVersion[]) {
  const current = parse(source.version)
  if (!current) return []
  return installed.flatMap(plugin => {
    const version = parse(plugin.version)
    if (plugin.package !== source.package || plugin.credentialProvider || !version || compare(version, current) <= 0) return []
    return [{ plugin, version, stable: !version.pre.length && !plugin.origin?.prerelease }]
  }).sort((a, b) => compare(b.version, a.version))
}

function record(map: Maxima, id: string, version: Version) {
  const previous = map.get(id)
  if (!previous || compare(version, previous) > 0) map.set(id, version)
}

function source(origin: PluginOrigin) {
  return origin.sourceId ? `private:${origin.sourceId}`
    : JSON.stringify([origin.instanceId, String(origin.repositoryId), origin.repository])
}

type Check = { stable: Maxima; all: Maxima; warning: string }

async function check(origin: PluginOrigin, catalog: ListPluginSourcesResponse | null, signal: AbortSignal): Promise<Check> {
  const stable: Maxima = new Map()
  const all: Maxima = new Map()
  const unavailable = { stable, all, warning: 'Update check unavailable' }
  if (!catalog) return unavailable
  const target = originTarget(origin, catalog.instances)
  if (!target || (origin.sourceId ? !catalog.sources.some(s => s.id === origin.sourceId) : !catalog.discoveryEnabled)) return unavailable
  let partial = false
  // FetchPlugin accepts zero-based pages below 1000.
  for (let page = 0; page < 1000 && !signal.aborted; page++) {
    try {
      const { data } = await pollPlugin(target, page, origin.prerelease, signal, () => !signal.aborted)
      partial ||= data.warnings.length > 0
      for (const release of data.releases) {
        if (release.tag.length > 65 || !release.tag.startsWith('v')) continue
        const version = parse(release.tag.slice(1))
        if (!version) continue
        record(all, release.package, version)
        if (!release.prerelease && !version.pre.length) record(stable, release.package, version)
      }
      if (!data.more) return { stable, all, warning: partial ? 'Incomplete' : '' }
    } catch {
      if (!page) return unavailable
      break
    }
  }
  return { stable, all, warning: 'Incomplete' }
}

export function usePluginUpdates(plugins: Ref<PluginVersion[]>, tab: Ref<string>) {
  const catalog = shallowRef<ListPluginSourcesResponse | null>()
  const checks = ref(new Map<string, Check>())
  const github = ref(new Map<string, GithubUpdate>())
  function remember(instance: string, update: GithubUpdate) {
    const key = JSON.stringify([instance, String(update.repositoryId), update.repository])
    if ((github.value.get(key)?.checkedEpoch ?? 0n) > update.checkedEpoch) return
    github.value.delete(key)
    if (github.value.size >= 64) github.value.delete(github.value.keys().next().value ?? '')
    github.value.set(key, update)
  }
  watch(catalog, config => {
    github.value.clear()
    if (config?.discoveryEnabled && !config.githubReleaseCredentialId) {
      for (const update of config.githubUpdates) remember('', update)
    }
  }, { flush: 'sync' })
  function isGithub(origin: PluginOrigin) {
    return !origin.sourceId && (!origin.instanceId || origin.transport === 'github'
      || catalog.value?.instances.some(i => i.id === origin.instanceId && i.provider === 'github'))
  }
  watch([plugins, catalog, tab], ([rows, config, active], previous, cleanup) => {
    if (previous[1] !== config || previous[0] !== rows) checks.value.clear()
    if (active !== 'Installed' || config === undefined) return
    const controller = new AbortController()
    cleanup(() => controller.abort())
    const origins = new Map<string, PluginOrigin>()
    // Share one listing per source, including prereleases if any installed version needs them.
    for (const { origin } of rows) {
      if (!origin || isGithub(origin)) continue
      const key = source(origin)
      if (origin.prerelease || !origins.has(key)) origins.set(key, origin)
    }
    const queue = origins.entries()
    async function worker() {
      for (const [key, origin] of queue) {
        if (controller.signal.aborted) return
        const result = await check(origin, config ?? null, controller.signal)
        if (controller.signal.aborted) return
        const previous = checks.value.get(key)
        if (result.warning && previous) {
          for (const [id, version] of previous.stable) record(result.stable, id, version)
          for (const [id, version] of previous.all) record(result.all, id, version)
        }
        checks.value.set(key, result)
      }
    }
    void Promise.all([worker(), worker()])
  })
  const installed = computed(() => {
    const maxima: Maxima = new Map()
    for (const row of plugins.value) {
      const version = parse(row.version)
      if (version) record(maxima, row.package, version)
    }
    return maxima
  })
  function evidence(row: PluginVersion) {
    const current = parse(row.version)
    const local = installed.value.get(row.package)
    const result = row.origin && checks.value.get(source(row.origin))
    let remote = (row.origin?.prerelease ? result?.all : result?.stable)?.get(row.package)
    let warning = result?.warning
    if (row.origin && isGithub(row.origin)) {
      const update = github.value.get(source(row.origin))
      const checked = Number(update?.checkedEpoch ?? 0n) * 1000
      warning = 'Not checked'
      if (update && update.package === row.package && Date.now() - checked < 48 * 3600_000) {
        remote = parse(row.origin.prerelease ? update.overall : update.stable)
        warning = `${update.incomplete ? 'Incomplete · ' : ''}Last checked ${new Date(checked).toLocaleString()}`
      }
    }
    const reasons = []
    if (current && local && compare(local, current) > 0) reasons.push(`${local.text} installed`)
    if (current && remote && compare(remote, current) > 0 && (!local || compare(local, remote) !== 0)) {
      reasons.push(`${remote.text} available`)
    }
    return { reasons: reasons.join(' · '), warning }
  }
  return { catalog, evidence, remember }
}
