<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { ConnectError } from '@connectrpc/connect'
import { ChevronRight, LoaderCircle, Search, Terminal } from '@lucide/vue'
import MarketplaceRepository from './MarketplaceRepository.vue'
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { toast } from 'vue-sonner'
import { errorMessage, pluginClient } from '@/api/client'
import CredentialPicker from '@/components/CredentialPicker.vue'
import NodeIcon from '@/components/NodeIcon.vue'
import { forgeProviders } from '@/lib/forgeCredentials'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group'
import MarketplaceRow from '@/components/plugins/MarketplaceRow.vue'
import PluginQualityBadge from '@/components/plugins/PluginQualityBadge.vue'
import PluginTabs from '@/components/plugins/PluginTabs.vue'
import PluginProgress from '@/components/PluginProgress.vue'
import PluginDevelopment from '@/components/PluginDevelopment.vue'
import MarketplaceInstances from '@/components/MarketplaceInstances.vue'
import { useConfirm } from '@/composables/useConfirm'
import { existingInstallation, originTarget, pollPlugin, repositoryTarget, type PluginJob as Job, type Remote, type Target } from '@/lib/pluginFetch'
import {
  PluginSourceSchema,
  MarketplaceQuerySchema,
  MarketplaceBrowseSchema,
  PublicGithubSearchSchema,
  PublicGithubBrowseSchema,
  GithubLimitReason,
  type BrowseGithubResponse,
  type GithubUpdate,
  SearchQuotaSchema,
  type SearchQuota,
  type MarketplaceInstance,
  type ListPluginSourcesResponse,
  PluginFetchPhase,
  PluginSelectionSchema,
  type PluginVersion,
  type CuratedPlugin,
  type PluginOrigin,
  type PluginSource,
  type PluginRepository,
  type SearchPluginsResponse,
} from '@/gen/wormation/v1/plugin_pb'

const tab = defineModel<string>({ required: true })
const props = defineProps<{ installed: PluginVersion[]; curated?: Map<string, CuratedPlugin> }>()
const emit = defineEmits<{ existing: [job: Job]; installed: [plugin: PluginVersion | undefined]; catalog: [data: ListPluginSourcesResponse | null]; githubUpdate: [instance: string, update: GithubUpdate]; installCurated: [plugin: CuratedPlugin] }>()
const confirm = useConfirm()
// Assume the default until the settings arrive, so the tabs do not change place.
const curatedEnabled = ref(true)
const instances = ref<MarketplaceInstance[]>([])
const available = computed(() => instances.value.filter(i => i.enabled))
const instanceId = ref('')
const selected = computed(() => available.value.find(i => i.id === instanceId.value))
const sources = ref<PluginSource[]>([])
const discovery = ref(false)
const form = ref<PluginSource>()
const query = ref('')
const results = ref<SearchPluginsResponse>()
const searchPage = ref(0)
const filter = ref('')
const listRows = ref<PluginRepository[]>([])
const listResults = ref<SearchPluginsResponse>()
const browsePage = ref<BrowseGithubResponse>()
const listLoadedPages = ref(0)
const listPage = ref(0)
const listMore = ref(false)
const listTruncated = ref(false)
const listPartial = ref(false)
const listWarnings = ref<string[]>([])
const listError = ref('')
const listLoading = ref(false)
const listLast = ref<{ append?: boolean; refresh?: boolean; continuation?: string; page?: number }>({})
let listRequest = 0
let suppressList = false
const githubCredential = ref('')
const githubRevision = ref(0n)
const releaseCredential = ref('')
const releaseRevision = ref(0n)
const browseEnabled = ref(false)
const usesJobList = computed(() => !!selected.value || !!githubCredential.value)
const listEnabled = computed(() => discovery.value && (!!selected.value || browseEnabled.value))
const filteredListRows = computed(() => {
  const words = filter.value.toLocaleLowerCase().split(/\s+/).filter(Boolean)
  return listRows.value.filter(repo => {
    const text = `${repo.name} ${repo.description}`.toLocaleLowerCase()
    return words.every(word => text.includes(word))
  })
})
const listPageRows = computed(() => usesJobList.value
  ? filteredListRows.value.slice(listPage.value * 20, listPage.value * 20 + 20)
  : listResults.value?.repositories ?? [])
const listHasNext = computed(() => usesJobList.value
  ? filteredListRows.value.length > (listPage.value + 1) * 20
  : !!listResults.value?.more)
const listCanLoadMore = computed(() => usesJobList.value
  ? listMore.value && !listTruncated.value
  : !!browsePage.value?.continuation)
const repository = ref('')
const coreQuota = ref<SearchQuota>()
const coreReset = computed(() => Number(coreQuota.value?.resetEpoch ?? 0n) * 1000)
const coreBlock = ref<{ until: number; reserve: boolean }>()
const coreRemaining = computed(() => Math.max(0, Math.ceil(((coreBlock.value?.until ?? 0) - now.value) / 1000)))
const submitted = ref('')
const quota = ref<SearchQuota>()
const now = ref(Date.now())
const blocked = ref<{ key: string; until: number }>()
const tested = ref<{ credential: string; until: number; info?: SearchQuota }>()
const testDelay = computed(() => Math.max(0, Math.ceil(((tested.value?.until ?? 0) - now.value) / 1000)))
const testReset = computed(() => Number(tested.value?.info?.resetEpoch ?? 0n) * 1000)
const remaining = computed(() => Math.max(0, Math.ceil(((blocked.value?.until ?? 0) - now.value) / 1000)))
const listBlocked = computed(() => remaining.value > 0 && blocked.value?.key === 'list')
const resetTime = computed(() => Number(quota.value?.resetEpoch ?? 0n) * 1000)
let clock: ReturnType<typeof setInterval> | undefined
function tick() {
  now.value = Date.now()
  if (resetTime.value && resetTime.value <= now.value) quota.value = undefined
  if (coreReset.value && coreReset.value <= now.value) coreQuota.value = undefined
  if (testReset.value && testReset.value <= now.value && tested.value) tested.value.info = undefined
  if (!remaining.value && !resetTime.value && !testDelay.value && !testReset.value && !coreReset.value && !coreRemaining.value) {
    clearInterval(clock)
    clock = undefined
  }
}
function clearSearch() {
  clearInterval(clock)
  clock = undefined
  blocked.value = quota.value = results.value = undefined
  tested.value = undefined
  coreQuota.value = coreBlock.value = undefined
  repository.value = ''
  submitted.value = ''
  searchPage.value = 0
  query.value = ''
}
function resetList() {
  listRequest++
  listRows.value = []
  listResults.value = undefined
  browsePage.value = undefined
  listLoadedPages.value = 0
  listPage.value = 0
  listMore.value = false
  listTruncated.value = false
  listPartial.value = false
  listWarnings.value = []
  listError.value = ''
  listLoading.value = false
  listLast.value = {}
  filter.value = ''
}
function actionKey(text: string, index: number) {
  return `${index}:${text.trim().replace(/ +/g, ' ')}`
}
function disabled(text: string, index: number) {
  return remaining.value > 0 && blocked.value?.key === actionKey(text, index)
}
function observeConnectError(key: string, e: unknown) {
  if (!(e instanceof ConnectError)) return
  const header = (name: string) => {
    const value = e.metadata.get(name)
    return value && /^\d+$/.test(value) && Number.isSafeInteger(Number(value)) ? Number(value) : undefined
  }
  const limit = header('x-ratelimit-limit')
  const left = header('x-ratelimit-remaining')
  const reset = header('x-ratelimit-reset')
  const info = limit !== undefined || left !== undefined || reset !== undefined
    ? create(SearchQuotaSchema, { limit, remaining: left, resetEpoch: reset ? BigInt(reset) : undefined }) : undefined
  observe(key, info, header('retry-after'))
}
function observe(key: string, info?: SearchQuota, delay?: number) {
  if (info) quota.value = info
  if (delay) blocked.value = { key, until: Date.now() + delay * 1000 }
  startClock()
}
function startClock() {
  if (!clock) clock = setInterval(tick, 1000)
  tick()
}
const remote = ref<Remote>()
const prerelease = ref(false)
const page = ref(0)
const listing = ref<Job>()
const review = ref<Job>()
const accepted = ref(false)
const busy = ref(false)
const phase = ref<'Queue' | 'Download' | 'Validate' | 'Install'>()
const selection = ref('')
const validationLog = ref<string[]>([])
const logPanel = ref<HTMLElement>()
watch(() => validationLog.value.length, () => {
  const panel = logPanel.value
  if (panel) panel.scrollTop = panel.scrollHeight
}, { flush: 'post' })
watch(() => props.installed, versions => {
  const mark = (repos: PluginRepository[] | undefined) => {
    for (const repo of repos ?? []) {
      repo.installed = versions.some(v => v.origin?.repositoryId === repo.id && v.origin.instanceId === instanceId.value)
    }
  }
  mark(results.value?.repositories)
  mark(listRows.value)
  mark(listResults.value?.repositories)
})
const error = ref('')
const preview = computed(() => review.value?.data.preview)
const previous = computed(() => props.installed.filter((v) => v.package === preview.value?.package))
const controller = new AbortController()
const signal = controller.signal
onUnmounted(() => {
  generation++
  clearSearch()
  controller.abort()
})

function reset() {
  validationLog.value = []
  listing.value = undefined
  review.value = undefined
  remote.value = undefined
  form.value = undefined
  error.value = ''
}
watch(tab, () => {
  reset()
  clearSearch()
  resetList()
  if (tab.value === 'Marketplace' && discovery.value && listEnabled.value) void loadList({ page: 0 })
}, { flush: 'sync' })
let generation = 0
watch(instanceId, () => {
  generation++
  clearSearch()
  resetList()
  reset()
  results.value = undefined
  searchPage.value = page.value = 0
  prerelease.value = accepted.value = busy.value = false
  phase.value = undefined
  if (!suppressList && tab.value === 'Marketplace' && discovery.value && listEnabled.value) {
    void loadList({ page: 0 })
  }
}, { flush: 'sync' })
async function run(action: () => Promise<void>) {
  if (busy.value) return
  const current = generation
  busy.value = true
  error.value = ''
  try {
    await action()
  } catch (e) {
    if (generation === current) error.value = errorMessage(e)
  } finally {
    if (generation === current) {
      busy.value = false
      phase.value = undefined
    }
  }
}
async function load() {
  const data = await pluginClient.listPluginSources({}, { signal }).catch(error => {
    if (!signal.aborted) emit('catalog', null)
    throw error
  })
  if (signal.aborted) return
  emit('catalog', data)
  const previousInstance = selected.value
  suppressList = true
  clearSearch()
  resetList()
  discovery.value = data.discoveryEnabled
  githubCredential.value = data.githubCredentialId
  githubRevision.value = data.githubRevision
  releaseCredential.value = data.githubReleaseCredentialId
  releaseRevision.value = data.githubReleaseRevision
  browseEnabled.value = data.githubListEnabled || (data.githubBrowseEnabled && !data.githubCredentialId)
  curatedEnabled.value = data.curatedEnabled
  sources.value = data.sources
  instances.value = data.instances
  if (previousInstance && !selected.value) {
    instanceId.value = ''
    error.value = `${previousInstance.name} is disabled or no longer registered.`
  }
  results.value = undefined
  suppressList = false
  if (tab.value === 'Marketplace' && discovery.value && listEnabled.value) {
    void loadList({ page: 0 })
  }
}
onMounted(() => run(load))
function testInstance(item: MarketplaceInstance) {
  return run(async () => {
    const current = generation
    await pollPlugin({ case: 'testInstance', value: item }, 0, false, signal, () => current === generation, job => {
      if (item.provider !== 'github' || !job.ready) return
      tested.value = { credential: item.credentialId, until: Date.now() + (job.retrySeconds ?? 0) * 1000, info: job.quota }
      observe('')
    })
    toast.success('Connection verified')
  })
}
type ListOptions = { append?: boolean; refresh?: boolean; continuation?: string; page?: number }
async function loadList(options: ListOptions = {}) {
  if (!listEnabled.value) return
  const current = generation
  const request = ++listRequest
  const opts = { ...options }
  listLast.value = opts
  const append = !!opts.append && usesJobList.value
  listLoading.value = true
  listError.value = ''
  try {
    if (usesJobList.value) {
      const upstream = append ? listLoadedPages.value : 0
      const target: Target = selected.value
        ? { case: 'marketplaceBrowse', value: create(MarketplaceBrowseSchema, {
          instanceId: selected.value.id, revision: selected.value.revision,
        }) }
        : { case: 'publicGithubBrowse', value: create(PublicGithubBrowseSchema, { expectedRevision: githubRevision.value }) }
      const job = await pollPlugin(target, upstream, false, signal, () => current === generation && request === listRequest, data => {
        if (data.retrySeconds) observe('list', data.quota, data.retrySeconds)
        else if (data.quota) quota.value = data.quota
      }, false)
      if (current !== generation || request !== listRequest) return
      const result = job.data.search
      if (!result) throw new Error('Plugin list unavailable. Refresh Marketplace.')
      if (append) {
        const seen = new Set(listRows.value.map(repo => `${repo.id}:${repo.name}`))
        const added = result.repositories.filter(repo => {
          const key = `${repo.id}:${repo.name}`
          if (seen.has(key)) return false
          seen.add(key)
          return true
        })
        listRows.value = [...listRows.value, ...added]
      } else {
        listRows.value = result.repositories
      }
      if (!append) listPage.value = 0
      listLoadedPages.value = upstream + 1
      listMore.value = job.data.more || result.more
      listTruncated.value = job.data.truncated || result.truncated
      listPartial.value = result.partial
      listWarnings.value = job.data.warnings
      observe('list', job.data.quota ?? result.quota, job.data.retrySeconds ?? result.retrySeconds)
    } else {
      const local = opts.page ?? 0
      const browse = await pluginClient.browseGithub({
        query: filter.value, page: local, refresh: !!opts.refresh,
        continuation: opts.continuation ?? '',
      }, { signal })
      if (current !== generation || request !== listRequest) return
      const result = browse.results
      if (!result) throw new Error('Plugin list unavailable. Refresh Marketplace.')
      browsePage.value = browse
      listResults.value = result
      listPage.value = local
      listPartial.value = result.partial
      listTruncated.value = result.truncated
      listWarnings.value = []
      observe('list', result.quota, result.retrySeconds)
    }
  } catch (e) {
    if (current === generation && request === listRequest) {
      observeConnectError('list', e)
      const message = errorMessage(e)
      const retry = /Retry in (\d+) seconds\.?/.exec(message)
      if (retry) observe('list', quota.value, Number(retry[1]))
      listError.value = message
    }
  } finally {
    if (current === generation && request === listRequest) listLoading.value = false
  }
}
function retryList() {
  return loadList(listLast.value)
}
function moreList() {
  if (usesJobList.value) return loadList({ append: true })
  return loadList({ continuation: browsePage.value?.continuation })
}
function previousListPage() {
  if (usesJobList.value) {
    listPage.value = Math.max(0, listPage.value - 1)
    return
  }
  return loadList({ page: Math.max(0, listPage.value - 1) })
}
function nextListPage() {
  if (usesJobList.value) {
    if (listHasNext.value) listPage.value++
    return
  }
  return loadList({ page: listPage.value + 1 })
}
watch(filter, () => {
  if (usesJobList.value) {
    listPage.value = 0
    return
  }
  if (tab.value === 'Marketplace' && discovery.value && listEnabled.value && !results.value && !remote.value
    && (browsePage.value || listResults.value)) {
    void loadList({ page: 0 })
  }
})
function search(index: number, text = query.value) {
  const term = text.trim()
  if (!term || disabled(term, index)) return
  return run(async () => {
    reset()
    const current = generation
    const key = actionKey(term, index)
    let data: SearchPluginsResponse | undefined
    try {
      if (selected.value || githubCredential.value) {
        const target: Target = selected.value
          ? { case: 'marketplace', value: create(MarketplaceQuerySchema, {
            instanceId: selected.value.id, revision: selected.value.revision, operation: { case: 'search', value: term },
          }) }
          : { case: 'publicGithub', value: create(PublicGithubSearchSchema, { query: term, expectedRevision: githubRevision.value }) }
        data = (await pollPlugin(target, index, false, signal, () => current === generation, job => {
          if (job.error) observe(key, job.quota, job.retrySeconds)
        })).data.search
      } else {
        data = await pluginClient.searchPlugins({ query: term, page: index }, { signal })
      }
    } catch (e) {
      if (current === generation) observeConnectError(key, e)
      throw e
    }
    if (current !== generation) return
    if (!data) throw new Error('Search unavailable. Refresh Marketplace.')
    observe(key, data.quota, data.retrySeconds)
    submitted.value = term
    results.value = data
    searchPage.value = index
  })
}
function navigate(index: number) {
  return search(index, submitted.value)
}
function backToList() {
  results.value = undefined
  submitted.value = ''
  searchPage.value = 0
  if (blocked.value?.key !== 'list') blocked.value = undefined
  error.value = ''
}
function openRepository() {
  return run(async () => {
    reset()
    page.value = 0
    prerelease.value = false
    const job = await fetchJob({ case: 'openGithubRepository', value: repository.value.trim() })
    if (!job.data.githubRepository) throw new Error('Repository unavailable. Check owner/repository.')
    remote.value = repositoryTarget(job.data.githubRepository)
    listing.value = job
  })
}
async function fetchJob(target: Target, index = 0, allowCachedVersions = false): Promise<Job> {
  const current = generation
  const isPreview = target.case === 'preview'
  if (isPreview) {
    validationLog.value = []
    phase.value = 'Queue'
  }
  const builtin = target.case === 'github' || target.case === 'openGithubRepository' || (isPreview && remote.value?.case === 'github')
  return pollPlugin(target, index, prerelease.value, signal, () => current === generation, data => {
    if (data.ready && (builtin || selected.value?.provider === 'github')) {
      if (data.githubUpdate) emit('githubUpdate', instanceId.value, data.githubUpdate)
      if (data.quota) coreQuota.value = data.quota
      if (data.retrySeconds) coreBlock.value = { until: Date.now() + data.retrySeconds * 1000, reserve: data.limitReason === GithubLimitReason.PREVIEW_RESERVE }
      startClock()
    }
    if (isPreview) {
      validationLog.value = data.validationLog
      phase.value = data.phase === PluginFetchPhase.VALIDATING ? 'Validate'
        : data.phase === PluginFetchPhase.DOWNLOADING ? 'Download' : 'Queue'
    }
  }, allowCachedVersions, builtin ? releaseRevision.value : undefined)
}
function versions(target: Remote, index = 0, refresh = false) {
  return run(async () => {
    // A refused refresh can still leave enough quota to preview the current selection.
    const previous = refresh && target === remote.value ? listing.value : undefined
    reset()
    remote.value = target
    listing.value = previous
    listing.value = await fetchJob(target, index, target.case === 'github' && !releaseCredential.value && !refresh)
    page.value = index
  })
}
// The review shows permissions before anything is installed.
async function installLatest(repo: PluginRepository) {
  const tested = curatedFor(repo)
  if (tested) {
    emit('installCurated', tested)
    return
  }
  const target = repositoryTarget(repo, selected.value)
  await versions(target)
  const job = listing.value
  if (!job || remote.value !== target) return
  const index = job.data.releases.findIndex(release => !release.prerelease)
  if (index >= 0) await inspect(job.id, index)
}
// Repository IDs of the curated list belong to github.com.
function curatedFor(repo: PluginRepository) {
  return selected.value ? undefined : props.curated?.get(String(repo.id))
}
const testedRelease = computed(() => remote.value?.case === 'github'
  ? props.curated?.get(String(remote.value.value.id)) : undefined)
async function updates(origin: PluginOrigin) {
  if (busy.value) return
  suppressList = true
  tab.value = origin.sourceId ? 'Private sources' : 'Marketplace'
  // Let the parent's v-model change reset the previous tab before opening Versions.
  await nextTick()
  if (signal.aborted) {
    suppressList = false
    return
  }
  const target = originTarget(origin, available.value)
  if (!target) {
    suppressList = false
    reset()
    resetList()
    results.value = undefined
    error.value = `${origin.instanceName} is disabled or no longer registered.`
    return
  }
  instanceId.value = origin.instanceId
  prerelease.value = origin.prerelease
  suppressList = false
  return versions(target, 0, true)
}
/** Continue a catalog search here. */
async function find(text: string) {
  if (busy.value) return
  tab.value = 'Marketplace'
  await nextTick()
  if (signal.aborted || !discovery.value || !text) return
  query.value = text
  return search(0)
}
defineExpose({ updates, find })
function edit(item?: PluginSource) {
  reset()
  form.value = create(PluginSourceSchema, item ? { ...item } : {})
}
function save(source: PluginSource) {
  return run(async () => {
    await pluginClient.savePluginSource({ source }, { signal })
    reset()
    await load()
  })
}
async function remove(source: PluginSource) {
  if (
    !(await confirm({
      title: `Remove ${source.name}?`,
      message: 'Pending previews will expire. Installed versions and grants remain available.',
    }))
  )
    return
  await run(async () => {
    await pluginClient.removePluginSource({ id: source.id }, { signal })
    reset()
    await load()
  })
}
function inspect(listingId: string, index: number) {
  return run(async () => {
    const release = listing.value?.data.releases[index]
    if (!release) return
    selection.value = `${release.package} ${release.tag}`
    accepted.value = false
    review.value = undefined
    const job = await fetchJob({ case: 'preview', value: create(PluginSelectionSchema, { listingId, index }) })
    if (existingInstallation(job.data)) emit('existing', job)
    else review.value = job
  })
}
function install(previewId: string) {
  return run(async () => {
    phase.value = 'Install'
    const { plugin } = await pluginClient.installPlugin({ previewId, acceptSourceChange: accepted.value }, { signal })
    tab.value = 'Installed'
    emit('installed', plugin)
  })
}
</script>
<template>
  <div class="flex flex-col gap-4 text-sm">
    <PluginTabs
      v-model="tab"
      :installed="installed.length"
      :curated="curatedEnabled"
      :disabled="busy"
    />
    <slot />
    <ToggleGroup
      v-if="tab === 'Marketplace' || tab === 'Marketplace instances'"
      type="single"
      variant="outline"
      size="sm"
      aria-label="Community marketplace"
      :disabled="busy"
      :model-value="tab"
      @update:model-value="value => value && (tab = value as string)"
    >
      <ToggleGroupItem
        value="Marketplace"
        class="px-3"
      >
        Browse
      </ToggleGroupItem>
      <ToggleGroupItem
        value="Marketplace instances"
        class="px-3"
      >
        Instances
      </ToggleGroupItem>
    </ToggleGroup>
    <label
      v-if="tab === 'Marketplace' && discovery"
      class="block"
    >
      Marketplace instance
      <select
        v-model="instanceId"
        :disabled="phase === 'Install'"
        class="mt-1 block w-full max-w-xl rounded-md border bg-background p-2"
      >
        <option value="">GitHub · github.com</option>
        <option
          v-for="i in available"
          :key="i.id"
          :value="i.id"
        >{{ i.name }} · {{ forgeProviders.find(p => p.value === i.provider)?.label }} · {{ i.baseUrl }}</option>
      </select>
    </label>
    <fieldset
      :disabled="busy"
      class="min-w-0 space-y-4 empty:hidden"
    >
      <MarketplaceInstances
        v-if="tab === 'Marketplace instances'"
        :instances="instances"
        :discovery="discovery"
        :github-credential="githubCredential"
        :github-revision="githubRevision"
        :release-credential="releaseCredential"
        :release-revision="releaseRevision"
        :run="run"
        :reload="load"
        :test="testInstance"
        :tested="tested"
        :test-delay="testDelay"
      />
      <PluginDevelopment v-if="tab === 'Development'" />
      <template v-if="tab === 'Marketplace'">
        <p v-if="!discovery">
          Marketplace discovery is disabled by the operator.
        </p>
        <template v-else>
          <p v-if="coreQuota">
            GitHub releases:
            <span v-if="coreQuota.remaining !== undefined">{{ coreQuota.remaining }} remaining </span>
            <span v-if="coreQuota.limit !== undefined">· limit {{ coreQuota.limit }} </span>
            <span v-if="coreReset">· resets {{ new Date(coreReset).toLocaleTimeString() }}</span>
          </p>
          <p v-if="coreRemaining">
            {{ coreBlock?.reserve ? 'Remaining requests reserved for Preview.' : 'GitHub release limit reached.' }}
            Retry in {{ coreRemaining }}s.
          </p>
          <p v-if="quota">
            GitHub search:
            <span v-if="quota.remaining !== undefined">{{ quota.remaining }} remaining </span>
            <span v-if="quota.limit !== undefined">· limit {{ quota.limit }} </span>
            <span v-if="resetTime">· resets {{ new Date(resetTime).toLocaleTimeString() }}</span>
          </p>
          <p v-if="remaining">
            {{ blocked?.key === 'list' ? 'Retry loading plugins' : 'Retry the limited search' }} in {{ remaining }}s.
          </p>
          <p class="rounded-lg border bg-muted/40 p-3 text-muted-foreground">
            Anyone can publish here. The Wormation team has tested only releases that show a quality level. Review each publisher and release before
            installing.
          </p>
          <div
            v-if="!results && !remote"
            class="space-y-3"
          >
            <template v-if="listEnabled">
              <div class="flex flex-wrap items-center gap-2">
                <span v-if="usesJobList">{{ listRows.length }} plugins loaded<template v-if="filter.trim()"> · {{ filteredListRows.length }} matching</template></span>
                <span v-else-if="browsePage">{{ browsePage.loaded }} repositories loaded · checked {{ Math.floor(browsePage.ageSeconds / 60) }} minutes ago</span>
                <Button
                  variant="outline"
                  :disabled="listLoading || listBlocked"
                  @click="loadList({ refresh: true })"
                >
                  Refresh list
                </Button>
                <Button
                  v-if="listCanLoadMore"
                  variant="outline"
                  :disabled="listLoading || listBlocked"
                  @click="moreList"
                >
                  Load more plugins
                </Button>
              </div>
              <p
                v-if="listLoading"
                role="status"
                class="flex items-center gap-2 text-muted-foreground"
              >
                <LoaderCircle class="size-4 shrink-0 motion-safe:animate-spin" /> Loading plugins…
              </p>
              <p
                v-if="listError"
                role="alert"
                class="space-x-2 text-destructive"
              >
                <span>{{ listError }}</span>
                <Button
                  variant="outline"
                  :disabled="listLoading || listBlocked"
                  @click="retryList"
                >
                  Retry
                </Button>
              </p>
              <p v-if="listPartial && !listTruncated">
                The source returned partial results. Load more or use Search to check the rest of this marketplace.
              </p>
              <p v-if="listTruncated">
                Only the first 10 pages (up to 1,000 repositories) are shown. Use Search to find more.
              </p>
              <p
                v-for="warning in listWarnings"
                :key="warning"
              >
                {{ warning }}
              </p>
              <Input
                v-model="filter"
                aria-label="Filter loaded plugins"
                placeholder="Filter loaded plugins"
                class="max-w-xl"
                maxlength="100"
              />
              <p v-if="browsePage">
                Showing {{ filter.trim() ? `“${filter}”` : 'all loaded plugins' }} · page {{ listPage + 1 }}
                <span v-if="listResults?.staleAgeSeconds !== undefined"> · Cached results, {{ Math.floor(listResults.staleAgeSeconds / 60) }} minutes old</span>
              </p>
              <p v-else>
                Showing {{ filter.trim() ? `matches for “${filter}”` : 'all loaded plugins' }} · page {{ listPage + 1 }}
              </p>
              <p v-if="!listPageRows.length && !listLoading">
                {{ listError ? 'Could not load plugins from this marketplace.' : filter.trim() ? 'No matches in loaded plugins. Use Search to check the rest of this marketplace.' : 'No plugins found in this marketplace with the wormation-plugin topic.' }}
              </p>
              <MarketplaceRow
                v-for="repo in listPageRows"
                :key="`${repo.id}:${repo.name}`"
                :repo="repo"
                :instance="selected"
                :curated="curatedFor(repo)"
                @install="installLatest(repo)"
                @versions="versions(repositoryTarget(repo, selected))"
              />
              <div class="flex flex-wrap gap-2">
                <Button
                  v-if="listPage"
                  variant="outline"
                  :disabled="listLoading || listBlocked"
                  @click="previousListPage"
                >
                  Previous results
                </Button>
                <Button
                  v-if="listHasNext"
                  variant="outline"
                  :disabled="listLoading || listBlocked"
                  @click="nextListPage"
                >
                  Next results
                </Button>
              </div>
            </template>
            <p v-else-if="!selected">
              Browsing public plugins is disabled by the operator. Search GitHub or open a repository directly.
            </p>
          </div>
          <form
            v-if="!remote"
            aria-label="Search plugins"
            class="flex flex-wrap gap-2"
            @submit.prevent="search(0, query)"
          >
            <Input
              v-model="query"
              aria-label="Search plugins"
              placeholder="Search plugins"
              class="min-w-40 flex-1"
              maxlength="100"
            />
            <Button
              :disabled="!query.trim() || disabled(query, 0)"
            >
              <Search /> {{ selected ? 'Search' : 'Search GitHub' }}
            </Button>
          </form>
          <form
            v-if="!selected"
            aria-label="Open GitHub repository"
            class="flex flex-wrap gap-2"
            @submit.prevent="openRepository"
          >
            <Input
              v-model="repository"
              class="min-w-40 flex-1"
              aria-label="GitHub repository"
              placeholder="owner/repository"
              maxlength="165"
              required
            />
            <Button
              variant="outline"
              :disabled="!!coreRemaining || !repository.trim()"
            >
              Open repository
            </Button>
          </form>
          <template v-if="results && !remote">
            <Button
              variant="ghost"
              @click="backToList"
            >
              {{ listEnabled ? 'Back to available plugins' : 'Clear search results' }}
            </Button>
            <p>
              Search results for “{{ submitted }}” · page {{ searchPage + 1 }}
              <span v-if="results.staleAgeSeconds !== undefined"> · Cached results, {{ Math.floor(results.staleAgeSeconds / 60) }} minutes old</span>
            </p>
            <p v-if="results.partial">
              The instance returned partial results. Narrow your search.
            </p>
            <p v-if="!results.repositories.length">
              No matching repositories.
            </p>
            <MarketplaceRow
              v-for="repo in results.repositories"
              :key="repo.name"
              :repo="repo"
              :instance="selected"
              :curated="curatedFor(repo)"
              @install="installLatest(repo)"
              @versions="versions(repositoryTarget(repo, selected))"
            />
            <Button
              v-if="searchPage"
              variant="outline"
              :disabled="disabled(submitted, searchPage - 1)"
              @click="navigate(searchPage - 1)"
            >
              Previous results
            </Button>
            <Button
              v-if="results.more"
              variant="outline"
              :disabled="disabled(submitted, searchPage + 1)"
              @click="navigate(searchPage + 1)"
            >
              Next results
            </Button>
          </template>
        </template>
      </template>
      <template v-if="tab === 'Private sources' && !remote">
        <form
          v-if="form"
          class="grid max-w-xl gap-3"
          @submit.prevent="save(form)"
        >
          <label>Name<Input
            v-model="form.name"
            required
            :disabled="!!form.id"
          /></label>
          <label>HTTPS clone URL<Input
            v-model="form.repository"
            required
            :disabled="!!form.id"
          /></label>
          <label>Expected package ID<Input
            v-model="form.package"
            required
            :disabled="!!form.id"
          /></label>
          <div class="space-y-1">
            <label for="git-source-credential">Read-only HTTP Basic credential</label>
            <CredentialPicker
              v-model="form.credentialId"
              input-id="git-source-credential"
              :types="['httpBasic']"
              anonymous
            />
          </div>
          <div class="flex gap-2">
            <Button
              type="button"
              variant="outline"
              @click="
                run(async () => {
                  if (form) {
                    await fetchJob({ case: 'test', value: form })
                    toast.success('Access verified')
                  }
                })
              "
            >
              Test access
            </Button>
            <Button type="submit">
              Save source
            </Button>
            <Button
              type="button"
              variant="ghost"
              @click="reset"
            >
              Cancel
            </Button>
          </div>
        </form>
        <template v-else>
          <Button @click="edit()">
            Add Git source
          </Button>
          <div
            v-for="s in sources"
            :key="s.id"
            class="space-y-2 border-b pb-3"
          >
            <p class="break-all">
              <strong>{{ s.name }}</strong> · {{ s.package }} · {{ s.repository }}
            </p>
            <div class="flex flex-wrap gap-2">
              <Button
                variant="outline"
                @click="versions({ case: 'sourceId', value: s.id })"
              >
                Refresh versions
              </Button>
              <Button
                variant="outline"
                @click="edit(s)"
              >
                Rotate credential
              </Button>
              <Button
                variant="ghost"
                @click="remove(s)"
              >
                Remove source
              </Button>
            </div>
          </div>
        </template>
      </template>
      <PluginProgress
        v-if="phase || review"
        :name="selection"
        :stage="phase ?? 'Review'"
      />
      <details
        v-if="validationLog.length && (phase || review || error)"
        :open="phase === 'Validate' || !!error"
        class="group overflow-hidden rounded-lg border bg-muted/30"
      >
        <summary class="flex cursor-pointer items-center gap-2 px-4 py-2 text-xs font-medium">
          <Terminal class="size-4" />
          Validation log
          <span class="ml-auto text-muted-foreground">Seconds since validation started</span>
          <ChevronRight class="size-4 group-open:rotate-90" />
        </summary>
        <ol
          ref="logPanel"
          role="log"
          aria-label="Validation log"
          tabindex="0"
          class="max-h-52 overflow-y-auto border-t bg-zinc-950 px-4 py-3 font-mono text-xs leading-6 text-zinc-200"
        >
          <li
            v-for="(line, index) in validationLog"
            :key="index"
            class="whitespace-pre-wrap [overflow-wrap:anywhere] last:text-emerald-300"
          >
            {{ line }}
          </li>
        </ol>
      </details>
      <template v-if="remote && !review && !phase">
        <div class="flex flex-wrap items-center gap-3">
          <Button
            variant="ghost"
            @click="reset"
          >
            Back
          </Button>
          <MarketplaceRepository
            v-if="remote.case === 'github'"
            :name="remote.value.name"
            :instance="undefined"
          />
          <MarketplaceRepository
            v-else-if="remote.case === 'marketplace' && remote.value.operation.case === 'repository' && selected"
            :name="remote.value.operation.value.name"
            :instance="selected"
          />
          <strong v-else>{{ sources.find((s) => s.id === remote?.value)?.name }}</strong>
          <label><input
            v-model="prerelease"
            type="checkbox"
            @change="versions(remote)"
          > Include prereleases</label>
          <Button
            variant="outline"
            :disabled="!!coreRemaining && (remote.case === 'github' || (remote.case === 'marketplace' && selected?.provider === 'github'))"
            @click="versions(remote, 0, true)"
          >
            Refresh versions
          </Button>
        </div>
        <template v-if="listing">
          <p
            v-for="warning in listing.data.warnings"
            :key="warning"
          >
            {{ warning }}
          </p>
          <p v-if="!listing.data.releases.length">
            No eligible tags. Publish a v&lt;SemVer&gt; release or tagged bundle.
          </p>
          <div
            v-for="(r, i) in listing.data.releases"
            :key="r.tag"
            class="flex items-center justify-between gap-2 border-b pb-2"
          >
            <span>{{ r.package }} {{ r.tag }}
              {{
                r.prerelease
                  ? '· Prerelease'
                  : page === 0 && i === listing.data.releases.findIndex((v) => !v.prerelease)
                    ? '· Recommended'
                    : ''
              }}
              <template v-if="testedRelease?.tag === r.tag">
                <span class="rounded-md bg-primary/10 px-2 py-0.5 text-xs font-medium text-primary-text">Tested</span>
                <PluginQualityBadge
                  :level="testedRelease.quality"
                  class="ml-1"
                />
              </template></span>
            <Button
              variant="outline"
              :disabled="!!coreRemaining && !coreBlock?.reserve && (remote.case === 'github' || (remote.case === 'marketplace' && selected?.provider === 'github'))"
              @click="inspect(listing.id, i)"
            >
              Preview
            </Button>
          </div>
          <Button
            v-if="page"
            @click="versions(remote, page - 1)"
          >
            Previous versions
          </Button>
          <Button
            v-if="listing.data.more"
            @click="versions(remote, page + 1)"
          >
            Next versions
          </Button>
        </template>
      </template>
      <div
        v-if="review && preview && preview.origin && !phase"
        class="space-y-3 break-all rounded-lg border p-4"
      >
        <h2 class="flex items-center gap-2 text-lg font-semibold">
          <NodeIcon
            :name="preview.icon || 'package'"
            :glyph="preview.customIcon"
            class="size-5 shrink-0 text-primary"
          />
          {{ preview.package }} {{ preview.version }}
        </h2>
        <p>
          <span v-if="preview.origin.instanceName">{{ preview.origin.instanceName }} · {{ preview.origin.baseUrl }} · </span>
          {{ preview.origin.repository }} · {{ preview.origin.tag }} ·
          {{ preview.origin.signed ? 'Verified signature' : 'Unsigned' }}
        </p>
        <p>
          Commit: {{ preview.origin.commit }}<br>Bundle SHA-256: {{ preview.origin.bundleDigest }}<br>Component
          SHA-256: {{ preview.digest }}
        </p>
        <p
          v-if="preview.providerPin"
          class="break-all"
        >
          {{ preview.credentialProvider ? 'Data-only credential provider' : 'Requires installed credential provider' }}:
          <code>{{ preview.providerPin }}</code>
        </p>
        <p v-if="preview.credentialProvider">
          Approve credential types after installation to save accounts before installing any plugins.
          Consumers require individual grants.
        </p>
        <p v-else>
          Exports: {{ preview.kinds.join(', ') }}<br>Hosts: {{ preview.requestedHosts.join(', ') || (preview.tenantHosts ? 'None requested' : 'None') }}
          <span v-if="preview.tenantHosts">· Administrator-approved hosts allowed</span>
          <span v-if="preview.hostsFromCredentials">· Hosts from credentials</span> ·
          Generic HTTP credential: {{ preview.requestsCredential ? 'Requested' : 'None' }}
        </p>
        <p
          v-for="request in preview.credentialRequests"
          :key="request.id"
        >
          {{ request.label }} · {{ request.strategy }} · {{ request.origin || 'Origin per credential' }}<br>
          {{ request.fields.join(', ') }} · {{ request.bindings.join('; ') }}
          <span v-if="request.testPath"> · Test: GET {{ request.testPath }}</span>
        </p>
        <p v-if="preview.credentialRequests.length && !preview.credentialProvider">
          This version requires new approvals. Share compatible credentials explicitly under Manage capabilities.
        </p>
        <details
          v-for="v in previous"
          :key="v.version"
        >
          <summary>
            Compare with {{ v.version }} · {{ v.digest === preview.digest ? 'Same component' : 'Changed component' }}
          </summary>
          <span v-if="v.origin?.instanceName">{{ v.origin.instanceName }} · </span>
          {{ v.origin?.repository || 'Manual upload' }} · {{ v.kinds.join(', ') }} · Hosts:
          {{ v.requestedHosts.join(', ') || 'None' }} · Generic HTTP credential: {{ v.requestsCredential ? 'Requested' : 'None' }}
          <p
            v-for="request in v.credentialRequests"
            :key="request.id"
          >
            {{ request.label }} · {{ request.strategy }} · {{ request.origin || 'Origin per credential' }} · {{ request.bindings.join('; ') }}
          </p>
        </details>
        <label v-if="review.data.sourceChange"><input
          v-model="accepted"
          type="checkbox"
        > I accept that this package comes from a different
          repository.</label>
        <p>Preview expires {{ new Date(review.data.expiresAt).toLocaleString() }}. New versions start disabled.</p>
        <div class="flex gap-2">
          <Button
            :disabled="review.data.sourceChange && !accepted"
            @click="install(review.id)"
          >
            Install version
          </Button>
          <Button
            variant="outline"
            @click="review = undefined"
          >
            Cancel
          </Button>
        </div>
      </div>
    </fieldset>
    <p
      v-if="busy && !phase"
      role="status"
      class="flex items-center gap-2 text-sm text-muted-foreground"
    >
      <LoaderCircle class="size-4 shrink-0 motion-safe:animate-spin" /> Loading…
    </p>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
  </div>
</template>
