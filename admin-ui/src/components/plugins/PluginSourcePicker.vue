<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { computed, onUnmounted, ref, shallowRef, watch } from 'vue'
import { errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { usePluginRetry } from '@/composables/usePluginRetry'
import {
  CuratedSelectionSchema, MarketplaceQuerySchema, PluginRepositorySchema, PluginSelectionSchema,
  type ListCuratedPluginsResponse, type ListPluginSourcesResponse, type PluginRepository, type PluginVersion,
} from '@/gen/wormation/v1/plugin_pb'
import { pollPlugin, repositoryTarget, type PluginJob, type Target } from '@/lib/pluginFetch'

const props = defineProps<{
  plugin: PluginVersion
  catalog: ListPluginSourcesResponse
  curated?: ListCuratedPluginsResponse
}>()
const emit = defineEmits<{ verified: [job: PluginJob] }>()
const tag = `v${props.plugin.version}`
const suggestions = computed(() => props.catalog.curatedEnabled
  ? props.curated?.plugins.filter(p => p.package === props.plugin.package) ?? [] : [])
const instances = computed(() => props.catalog.discoveryEnabled ? props.catalog.instances.filter(i => i.enabled) : [])
const registrations = computed(() => props.catalog.sources.filter(s => s.package === props.plugin.package))
const source = ref(suggestions.value.length === 1 ? `catalog:${suggestions.value[0]?.repositoryId}`
  : props.catalog.discoveryEnabled ? 'github' : registrations.value[0]?.id ?? '')
const suggestion = computed(() => suggestions.value.find(p => `catalog:${p.repositoryId}` === source.value))
const instance = computed(() => instances.value.find(i => i.id === source.value))
const registration = computed(() => registrations.value.find(s => s.id === source.value))
const query = ref('')
const repositories = shallowRef<PluginRepository[]>([])
const repository = shallowRef<PluginRepository>()
const nextSearch = ref(0)
const nextPage = ref(0)
const status = ref('')
const error = ref('')
const { retry, delay } = usePluginRetry(() => suggestion.value ? 'github' : source.value)
let controller: AbortController | undefined
function reset() {
  controller?.abort()
  status.value = error.value = ''
  repository.value = undefined
  repositories.value = []
  nextSearch.value = nextPage.value = 0
}
watch(source, () => { query.value = ''; reset() }, { flush: 'sync' })
watch(query, reset, { flush: 'sync' })
onUnmounted(() => controller?.abort())

async function lookup(searchPage = 0) {
  if (status.value || retry.value) return
  controller = new AbortController()
  const { signal } = controller
  const current = () => !signal.aborted
  const builtin = source.value === 'github' || !!suggestion.value
  const poll = (target: Target, page = 0) => pollPlugin(target, page, true, signal, current, data => {
    delay(data.retrySeconds)
  }, false, builtin ? props.catalog.githubReleaseRevision : undefined)
  error.value = ''
  status.value = `Looking for ${tag}…`
  try {
    const entry = suggestion.value
    const forge = instance.value
    let target: Target
    if (entry?.tag === tag && props.curated) {
      target = { case: 'curated', value: create(CuratedSelectionSchema, {
        package: entry.package, generation: props.curated.generation,
      }) }
    } else {
      if (forge && !repository.value) {
        status.value = `Searching ${forge.name}…`
        const { data } = await poll({ case: 'marketplace', value: create(MarketplaceQuerySchema, {
          instanceId: forge.id, revision: forge.revision, operation: { case: 'search', value: query.value.trim() },
        }) }, searchPage)
        if (!current()) return
        repositories.value = data.search?.repositories ?? []
        nextSearch.value = data.more ? searchPage + 1 : 0
        if (!repositories.value.length) error.value = 'No matching repository. Try another search or source.'
        return
      }
      if (entry) target = repositoryTarget(create(PluginRepositorySchema, { name: entry.repository, id: entry.repositoryId }))
      else if (registration.value) target = { case: 'sourceId', value: registration.value.id }
      else if (repository.value) target = repositoryTarget(repository.value, forge)
      else if (source.value === 'github') target = { case: 'openGithubRepository', value: query.value.trim() }
      else throw new Error('Choose an available source.')
      const { id, data } = await poll(target, nextPage.value)
      if (!current()) return
      if (target.case === 'openGithubRepository') repository.value = data.githubRepository
      const index = data.releases.findIndex(r => r.tag === tag && r.package === props.plugin.package)
      if (index < 0) {
        nextPage.value = data.more ? nextPage.value + 1 : 0
        throw new Error(data.more ? `${tag} was not on this page. Check the next page of releases.`
          : `No eligible release for ${props.plugin.package} ${tag}. Choose another source or install a different version separately.`)
      }
      target = { case: 'preview', value: create(PluginSelectionSchema, { listingId: id, index }) }
    }
    status.value = `Verifying ${tag}…`
    const job = await poll(target)
    if (!current()) return
    const { preview, comparison } = job.data
    if (!comparison) throw new Error('This server does not support linking. Refresh after the server upgrade.')
    if (!preview?.origin || preview.package !== props.plugin.package || preview.version !== props.plugin.version
      || comparison.installation !== props.plugin.installation) {
      throw new Error('Installation or release changed. Reload Installed and verify again.')
    }
    emit('verified', job)
  } catch (failure) {
    if (current()) error.value = errorMessage(failure)
  } finally {
    if (current()) status.value = ''
  }
}
</script>

<template>
  <form
    class="min-w-0 space-y-4 text-sm"
    @submit.prevent="lookup()"
  >
    <label class="grid min-w-0 gap-1">
      Source
      <select
        v-model="source"
        class="h-10 w-full min-w-0 rounded-md border bg-background px-2"
      >
        <option
          v-for="p in suggestions"
          :key="String(p.repositoryId)"
          :value="`catalog:${p.repositoryId}`"
        >GitHub · github.com/{{ p.repository }} · catalog</option>
        <option
          v-if="catalog.discoveryEnabled"
          value="github"
        >GitHub · github.com</option>
        <option
          v-for="i in instances"
          :key="i.id"
          :value="i.id"
        >{{ i.name }} · {{ i.provider }} · {{ i.baseUrl }}</option>
        <option
          v-for="s in registrations"
          :key="s.id"
          :value="s.id"
        >Registered Git · {{ s.name }}</option>
      </select>
    </label>
    <p v-if="suggestion">
      github.com/{{ suggestion.repository }} ·
      {{ suggestion.tag === tag ? 'Checks the tested bundle digest.' : `Only ${suggestion.tag} is rated. This lookup checks ${tag}.` }}
    </p>
    <p v-else-if="registration">
      {{ registration.name }} · {{ registration.repository }}
    </p>
    <label
      v-else-if="instance || source === 'github'"
      class="grid gap-1"
    >
      {{ instance ? `Search repositories on ${instance.name}` : 'GitHub repository (owner/repository)' }}
      <Input
        v-model="query"
        required
        maxlength="165"
        autocomplete="off"
      />
    </label>
    <p v-else>
      Register a Git source for this package or enable Marketplace discovery.
    </p>
    <fieldset
      v-if="repositories.length && instance"
      class="space-y-2"
    >
      <legend>Repository on {{ instance.provider }} · {{ instance.baseUrl }}</legend>
      <label
        v-for="repo in repositories"
        :key="String(repo.id)"
        class="flex items-center gap-2"
      >
        <input
          v-model="repository"
          type="radio"
          name="repository"
          :value="repo"
          :disabled="!!status"
          @change="nextPage = 0; error = ''"
        >
        {{ repo.name }}
      </label>
      <Button
        v-if="nextSearch && !repository"
        type="button"
        variant="outline"
        :disabled="!!status || retry > 0"
        @click="lookup(nextSearch)"
      >
        More repositories
      </Button>
    </fieldset>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <p
      v-if="status"
      role="status"
    >
      {{ status }}
    </p>
    <Button
      type="submit"
      :disabled="!source || !!status || retry > 0 || (!!instance && !!repositories.length && !repository)"
    >
      {{ retry ? `Retry in ${retry}s` : instance && !repository ? 'Search repositories' : nextPage ? 'Check next page' : 'Verify release' }}
    </Button>
  </form>
</template>
