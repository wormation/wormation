import { computed, ref, shallowRef, watch, type Ref } from 'vue'
import type { ListPluginSourcesResponse, PluginOrigin, PluginVersion } from '@/gen/wormation/v1/plugin_pb'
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

function record(map: Maxima, id: string, version: Version) {
  const previous = map.get(id)
  if (!previous || compare(version, previous) > 0) map.set(id, version)
}

function source(origin: PluginOrigin) {
  return origin.sourceId ? `private:${origin.sourceId}`
    : JSON.stringify([origin.instanceId, String(origin.repositoryId), origin.repository])
}

type Check = { versions: Maxima; warning: string }

async function check(origin: PluginOrigin, catalog: ListPluginSourcesResponse | null, signal: AbortSignal): Promise<Check> {
  const versions: Maxima = new Map()
  const unavailable = { versions, warning: 'Update check unavailable' }
  if (!catalog) return unavailable
  const target = originTarget(origin, catalog.instances)
  if (!target || (origin.sourceId ? !catalog.sources.some(s => s.id === origin.sourceId) : !catalog.discoveryEnabled)) return unavailable
  let partial = false
  // FetchPlugin accepts zero-based pages below 1000.
  for (let page = 0; page < 1000 && !signal.aborted; page++) {
    try {
      const { data } = await pollPlugin(target, page, false, signal, () => !signal.aborted)
      partial ||= data.warnings.length > 0
      for (const release of data.releases) {
        if (release.prerelease || release.tag.length > 65 || !release.tag.startsWith('v')) continue
        const version = parse(release.tag.slice(1))
        if (version && !version.pre.length) record(versions, release.package, version)
      }
      if (!data.more) return { versions, warning: partial ? 'Incomplete' : '' }
    } catch {
      if (!page) return unavailable
      break
    }
  }
  return { versions, warning: 'Incomplete' }
}

export function usePluginUpdates(plugins: Ref<PluginVersion[]>, tab: Ref<string>) {
  const catalog = shallowRef<ListPluginSourcesResponse | null>()
  const checks = ref(new Map<string, Check>())
  watch([plugins, catalog, tab], ([rows, config, active], previous, cleanup) => {
    if (previous[1] !== config || previous[0] !== rows) checks.value.clear()
    if (active !== 'Installed' || config === undefined) return
    const controller = new AbortController()
    cleanup(() => controller.abort())
    const origins = new Map<string, PluginOrigin>()
    for (const row of rows) if (row.origin) origins.set(source(row.origin), row.origin)
    const queue = origins.entries()
    async function worker() {
      for (const [key, origin] of queue) {
        if (controller.signal.aborted) return
        const result = await check(origin, config ?? null, controller.signal)
        if (controller.signal.aborted) return
        const previous = checks.value.get(key)
        if (result.warning && previous) {
          for (const [id, version] of previous.versions) record(result.versions, id, version)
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
    const remote = result?.versions.get(row.package)
    const reasons = []
    if (current && local && compare(local, current) > 0) reasons.push(`${local.text} installed`)
    if (current && remote && compare(remote, current) > 0 && (!local || compare(local, remote) !== 0)) {
      reasons.push(`${remote.text} available`)
    }
    return { reasons: reasons.join(' · '), warning: result?.warning }
  }
  return { catalog, evidence }
}
