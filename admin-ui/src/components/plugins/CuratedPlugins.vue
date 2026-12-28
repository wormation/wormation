<script setup lang="ts">
import { CircleCheck, Download, ExternalLink, RefreshCw, Search, Sparkles, Store } from '@lucide/vue'
import { computed, ref } from 'vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import SimpleSelect from '@/components/SimpleSelect.vue'
import type { useCuratedPlugins } from '@/composables/useCuratedPlugins'
import type { CuratedPlugin, PluginVersion } from '@/gen/wormation/v1/plugin_pb'
import { installState, qualityLevels } from '@/lib/pluginQuality'
import type { PluginJob } from '@/lib/pluginFetch'
import CuratedDetails from './CuratedDetails.vue'
import CuratedIcon from './CuratedIcon.vue'
import CuratedImage from './CuratedImage.vue'
import CuratedInstall from './CuratedInstall.vue'
import PluginQualityBadge from './PluginQualityBadge.vue'
import QualityChecks from './QualityChecks.vue'

const props = defineProps<{ curated: ReturnType<typeof useCuratedPlugins>; installed: PluginVersion[]; visible: boolean }>()
const emit = defineEmits<{
  existing: [job: PluginJob]
  installed: [plugins: PluginVersion[]]
  versions: [plugin: CuratedPlugin]
  manage: [plugin: PluginVersion]
  marketplace: [query: string]
}>()
const { list, loading, error, images, byPackage, load } = props.curated
const query = ref('')
const category = ref('')
const level = ref('0')
const explaining = ref(false)
const details = ref<CuratedPlugin>()
const queue = ref<CuratedPlugin[]>([])

const labels: Record<string, string | undefined> = { 'smart-home': 'Smart home' }
function categoryLabel(value: string) {
  return labels[value] ?? value.charAt(0).toUpperCase() + value.slice(1)
}
const categories = computed(() => [...new Set(list.value?.plugins.map(plugin => plugin.category))].sort())
const levelOptions = [
  { value: '0', label: 'Any quality' },
  ...qualityLevels.map(item => ({ value: String(item.value), label: item.label === 'Platinum' ? 'Platinum only' : `${item.label} or better` })),
]
const rows = computed(() => {
  const words = query.value.toLocaleLowerCase().split(/\s+/).filter(Boolean)
  return (list.value?.plugins ?? [])
    .filter(plugin => {
      const text = `${plugin.name} ${plugin.package} ${plugin.summary} ${plugin.category} ${plugin.repository}`.toLocaleLowerCase()
      return words.every(word => text.includes(word)) && (!category.value || plugin.category === category.value)
        && plugin.quality >= Number(level.value)
    })
    .sort((a, b) => a.name.localeCompare(b.name))
    .map(plugin => ({ plugin, state: installState(plugin, props.installed) }))
})
/** A search without a tested match can continue in the marketplace. */
const unmatched = computed(() => rows.value.length ? '' : query.value.trim())
const age = computed(() => {
  const minutes = Math.floor((list.value?.ageSeconds ?? 0) / 60)
  return minutes < 1 ? 'just now' : minutes < 60 ? `${minutes} min ago` : `${Math.floor(minutes / 60)} h ago`
})
/** Curated credential providers that this tenant still needs. */
function missingProviders(plugin: CuratedPlugin) {
  if (props.installed.some(v => v.package === plugin.package && `v${v.version}` === plugin.tag)) return []
  return plugin.requires.flatMap(name => {
    const provider = byPackage.value.get(name)
    const present = provider && props.installed.some(version =>
      version.package === provider.package && `v${version.version}` === provider.tag)
    return provider && !present ? [provider] : []
  })
}
function install(plugin: CuratedPlugin) {
  details.value = undefined
  queue.value = [...missingProviders(plugin), plugin]
}
function finished(plugins: PluginVersion[]) {
  queue.value = []
  emit('installed', plugins)
}
function clear() {
  query.value = category.value = ''
  level.value = '0'
}
defineExpose({ install })
</script>

<template>
  <div
    v-if="visible"
    class="space-y-5"
  >
    <div class="relative overflow-hidden rounded-2xl border bg-linear-to-br from-primary/20 via-primary/5 to-info/15 p-5 sm:p-7">
      <Sparkles
        class="absolute -top-6 -right-4 size-40 text-primary/10"
        aria-hidden="true"
      />
      <div class="relative max-w-2xl space-y-2">
        <h2 class="text-xl font-semibold sm:text-2xl">
          Tested by the Wormation team
        </h2>
        <p class="text-sm text-muted-foreground">
          Pick a plugin and choose Install. You approve what it may access before its nodes appear in the editor.
        </p>
        <div class="flex flex-wrap items-center gap-x-4 gap-y-1 text-sm">
          <button
            type="button"
            class="rounded font-medium text-primary-text underline-offset-4 hover:underline focus-visible:ring-2 focus-visible:ring-ring"
            :disabled="!list"
            @click="explaining = true"
          >
            What do the quality levels mean?
          </button>
          <a
            class="inline-flex items-center gap-1 text-primary-text underline-offset-4 hover:underline"
            href="https://github.com/wormation/plugin-catalog"
            target="_blank"
            rel="noopener noreferrer"
          >How we test <ExternalLink class="size-3.5" /></a>
        </div>
      </div>
    </div>

    <template v-if="list">
      <div class="flex flex-wrap items-center gap-2">
        <div class="relative min-w-56 flex-1">
          <Search
            class="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground"
            aria-hidden="true"
          />
          <Input
            v-model="query"
            type="search"
            aria-label="Find a tested plugin"
            placeholder="Find a plugin by name or service"
            class="pl-9"
            maxlength="100"
          />
        </div>
        <div class="w-48 max-sm:w-full">
          <SimpleSelect
            v-model="level"
            aria-label="Minimum quality"
            size="default"
            :options="levelOptions"
          />
        </div>
      </div>
      <div
        v-if="categories.length > 1"
        class="flex flex-wrap gap-1.5"
        role="group"
        aria-label="Category"
      >
        <Button
          v-for="value in ['', ...categories]"
          :key="value"
          size="sm"
          :variant="category === value ? 'default' : 'outline'"
          class="rounded-full"
          :aria-pressed="category === value"
          @click="category = value"
        >
          {{ value ? categoryLabel(value) : 'All' }}
        </Button>
      </div>
    </template>

    <div
      v-if="error || list?.retrySeconds !== undefined"
      :role="error && !list ? 'alert' : 'status'"
      class="flex flex-wrap items-center gap-3 rounded-lg border bg-muted/40 p-3 text-sm"
    >
      <span class="min-w-0 flex-1 basis-64">
        <template v-if="list">Could not refresh the list. Showing the copy from {{ age }}.</template>
        <template v-else>{{ error }}</template>
      </span>
      <Button
        size="sm"
        variant="outline"
        :disabled="loading"
        @click="load(true)"
      >
        Retry
      </Button>
      <Button
        v-if="!list"
        size="sm"
        @click="emit('marketplace', '')"
      >
        Open community marketplace
      </Button>
    </div>

    <div
      v-if="loading && !list"
      role="status"
      class="grid gap-4 sm:grid-cols-2 xl:grid-cols-3"
    >
      <span class="sr-only">Loading plugins…</span>
      <div
        v-for="n in 6"
        :key="n"
        class="h-72 rounded-2xl border bg-muted/50 motion-safe:animate-pulse"
      />
    </div>

    <ul
      v-if="rows.length"
      class="grid gap-4 sm:grid-cols-2 xl:grid-cols-3"
      aria-label="Tested plugins"
    >
      <li
        v-for="{ plugin, state } in rows"
        :key="plugin.package"
        class="group relative flex min-w-0 flex-col overflow-hidden rounded-2xl border bg-card text-card-foreground shadow-sm transition-all focus-within:border-primary/50 hover:border-primary/50 hover:shadow-lg motion-safe:hover:-translate-y-0.5"
      >
        <div class="relative">
          <CuratedImage
            v-if="plugin.screenshots[0]"
            :images="images"
            :package="plugin.package"
            :sha256="plugin.screenshots[0].thumbnailSha256"
            alt=""
            class="aspect-[16/8] w-full border-b [&_img]:object-cover [&_img]:object-top"
          />
          <div
            v-else
            class="grid aspect-[16/8] w-full place-items-center border-b bg-linear-to-br from-primary/15 via-muted to-info/15 text-primary-text"
          >
            <CuratedIcon
              :icon="plugin.icon"
              :category="plugin.category"
              class="size-12 opacity-80"
            />
          </div>
          <PluginQualityBadge
            :level="plugin.quality"
            class="absolute top-3 right-3 shadow-sm"
          />
        </div>
        <div class="flex flex-1 flex-col gap-3 p-4">
          <div class="flex items-start gap-3">
            <div
              v-if="plugin.screenshots.length"
              class="grid size-10 shrink-0 place-items-center rounded-xl bg-primary/10 text-primary-text"
            >
              <CuratedIcon
                :icon="plugin.icon"
                :category="plugin.category"
                class="size-5"
              />
            </div>
            <div class="min-w-0">
              <h3 class="font-semibold [overflow-wrap:anywhere]">
                <!-- The whole card opens the details; Install stays above it. -->
                <button
                  type="button"
                  class="text-left outline-none after:absolute after:inset-0 after:rounded-2xl focus-visible:after:ring-2 focus-visible:after:ring-ring"
                  @click="details = plugin"
                >
                  {{ plugin.name }}
                </button>
              </h3>
              <p class="text-xs text-muted-foreground">
                {{ plugin.credentialProvider ? 'Credential provider' : categoryLabel(plugin.category) }} · {{ plugin.tag }}
              </p>
            </div>
          </div>
          <p class="line-clamp-3 flex-1 text-sm text-muted-foreground">
            {{ plugin.summary }}
          </p>
          <div class="relative z-10 flex items-center justify-between gap-2">
            <span class="text-xs text-muted-foreground">
              <template v-if="state.kind === 'other'">{{ state.versions[0]?.version }} installed</template>
            </span>
            <Button
              v-if="state.kind === 'tested' && state.tested"
              size="sm"
              variant="outline"
              :aria-label="`Manage ${plugin.name}`"
              @click="emit('manage', state.tested)"
            >
              <CircleCheck class="text-emerald-600 dark:text-emerald-400" /> Installed
            </Button>
            <Button
              v-else
              size="sm"
              :aria-label="`Install ${plugin.name} ${plugin.tag}`"
              @click="install(plugin)"
            >
              <Download /> Install
            </Button>
          </div>
        </div>
      </li>
    </ul>
    <div
      v-else-if="list"
      class="rounded-2xl border border-dashed px-5 py-10 text-center text-sm"
    >
      <p>{{ list.plugins.length ? 'No tested plugin matches these filters.' : 'The catalog is empty.' }}</p>
      <Button
        v-if="list.plugins.length"
        class="mt-3"
        variant="outline"
        @click="clear"
      >
        Clear filters
      </Button>
    </div>
    <div
      v-if="list"
      class="flex flex-wrap items-center gap-3 rounded-2xl border bg-muted/30 p-4 text-sm"
    >
      <Store
        class="size-5 shrink-0 text-muted-foreground"
        aria-hidden="true"
      />
      <div class="min-w-0 flex-1 basis-64">
        <p class="font-medium">
          Can't find what you need?
        </p>
        <p class="text-muted-foreground">
          Anyone can publish in the community marketplace. Most of its plugins are not tested by us, so check the
          publisher before you install one.
        </p>
      </div>
      <Button
        variant="outline"
        class="h-auto min-h-9 max-w-full whitespace-normal [overflow-wrap:anywhere]"
        @click="emit('marketplace', unmatched)"
      >
        {{ unmatched ? `Search the community marketplace for “${unmatched}”` : 'Browse community marketplace' }}
      </Button>
    </div>
    <div
      v-if="list"
      class="flex flex-wrap items-center gap-2 text-xs text-muted-foreground"
    >
      <span>{{ rows.length }} of {{ list.plugins.length }} plugins · Checked {{ age }}</span>
      <Button
        size="xs"
        variant="ghost"
        :disabled="loading"
        @click="load(true)"
      >
        <RefreshCw :class="{ 'motion-safe:animate-spin': loading }" /> Refresh list
      </Button>
    </div>
  </div>

  <CuratedDetails
    v-if="details && list"
    :plugin="details"
    :rules="list.rules"
    :state="installState(details, installed)"
    :providers="missingProviders(details)"
    :images="images"
    @close="details = undefined"
    @install="install(details)"
    @versions="emit('versions', details); details = undefined"
    @manage="details && emit('manage', installState(details, installed).tested!); details = undefined"
  />
  <CuratedInstall
    v-if="queue.length && list"
    :queue="queue"
    :generation="list.generation"
    @existing="queue = []; emit('existing', $event)"
    @installed="finished"
    @close="queue = []"
    @refresh="queue = []; load(true)"
  />
  <Dialog v-model:open="explaining">
    <DialogContent class="flex max-h-[calc(100dvh-2rem)] flex-col sm:max-w-xl">
      <DialogHeader>
        <DialogTitle>Quality levels</DialogTitle>
        <DialogDescription>
          Each level includes the rules below it and applies to the tested release only. A level says how well a plugin
          works. Always review the access it requests.
        </DialogDescription>
      </DialogHeader>
      <div class="min-h-0 overflow-y-auto">
        <QualityChecks
          v-if="list"
          :rules="list.rules"
        />
      </div>
    </DialogContent>
  </Dialog>
</template>
