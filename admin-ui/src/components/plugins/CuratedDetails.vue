<script setup lang="ts">
import { CircleCheck, Download, ExternalLink, KeyRound } from '@lucide/vue'
import { computed } from 'vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import type { CuratedImages } from '@/composables/useCuratedPlugins'
import type { CuratedPlugin, QualityRule } from '@/gen/wormation/v1/plugin_pb'
import type { InstallState } from '@/lib/pluginQuality'
import CuratedIcon from './CuratedIcon.vue'
import PluginGallery from './PluginGallery.vue'
import PluginQualityBadge from './PluginQualityBadge.vue'
import QualityChecks from './QualityChecks.vue'

const props = defineProps<{
  plugin: CuratedPlugin
  rules: QualityRule[]
  state: InstallState
  providers: CuratedPlugin[]
  images: CuratedImages
}>()
const emit = defineEmits<{ install: []; versions: []; manage: []; close: [] }>()
const tested = computed(() => new Date(`${props.plugin.testedDate}T00:00:00`).toLocaleDateString(undefined, { dateStyle: 'medium' }))
const official = computed(() => /^wormation\//i.test(props.plugin.repository))
</script>

<template>
  <Dialog
    :open="true"
    @update:open="value => { if (!value) emit('close') }"
  >
    <DialogContent class="flex max-h-[calc(100dvh-2rem)] flex-col gap-0 overflow-hidden p-0 sm:max-w-3xl">
      <DialogHeader class="shrink-0 border-b bg-linear-to-br from-primary/10 to-transparent p-5 pr-12 text-left">
        <div class="flex flex-wrap items-center gap-4">
          <div class="grid size-14 shrink-0 place-items-center rounded-2xl border bg-card text-primary-text shadow-sm">
            <CuratedIcon
              :icon="plugin.icon"
              :category="plugin.category"
              class="size-7"
            />
          </div>
          <div class="min-w-0 flex-1 basis-52 space-y-1">
            <DialogTitle class="flex flex-wrap items-center gap-2 text-xl [overflow-wrap:anywhere]">
              {{ plugin.name }} <PluginQualityBadge :level="plugin.quality" />
            </DialogTitle>
            <DialogDescription class="[overflow-wrap:anywhere]">
              {{ plugin.summary }}
            </DialogDescription>
          </div>
          <Button
            v-if="state.kind !== 'tested'"
            size="lg"
            @click="emit('install')"
          >
            <Download /> Install {{ plugin.tag }}
          </Button>
          <Button
            v-else
            size="lg"
            variant="outline"
            @click="emit('manage')"
          >
            <CircleCheck /> Installed · Manage
          </Button>
        </div>
      </DialogHeader>
      <div class="min-h-0 space-y-6 overflow-y-auto overscroll-contain p-5">
        <p
          v-if="state.kind === 'other'"
          class="rounded-lg border bg-muted/40 p-3 text-sm"
        >
          Installed: {{ state.versions.map(version => version.version).join(', ') }}. Installing {{ plugin.tag }} keeps
          them, and your flows stay on their current version until you upgrade them.
        </p>
        <p
          v-if="providers.length"
          class="flex items-start gap-2 rounded-lg border bg-muted/40 p-3 text-sm"
        >
          <KeyRound class="mt-0.5 size-4 shrink-0" />
          <span>Also installs {{ providers.map(item => item.name).join(', ') }}, which holds the accounts for this plugin.</span>
        </p>
        <PluginGallery
          :plugin="plugin"
          :images="images"
        />
        <section class="space-y-3">
          <h3 class="font-semibold">
            Quality checks
          </h3>
          <QualityChecks
            :rules="rules"
            :checks="plugin.checks"
          />
          <a
            class="inline-flex items-center gap-1 text-sm text-primary-text hover:underline"
            :href="`https://github.com/wormation/plugin-catalog/blob/main/quality/${plugin.package}.json`"
            target="_blank"
            rel="noopener noreferrer"
          >Evidence for these checks <ExternalLink class="size-3.5" /></a>
        </section>
        <section class="space-y-3 text-sm">
          <h3 class="font-semibold">
            About this release
          </h3>
          <dl class="grid gap-x-6 gap-y-2 [overflow-wrap:anywhere] sm:grid-cols-[auto_minmax(0,1fr)] [&_dt]:text-muted-foreground">
            <dt>Tested release</dt>
            <dd>{{ plugin.tag }} · {{ tested }} with Wormation {{ plugin.testedWormation }}</dd>
            <dt>Repository</dt>
            <dd>
              <a
                class="inline-flex items-center gap-1 text-primary-text hover:underline"
                :href="`https://github.com/${plugin.repository}`"
                target="_blank"
                rel="noopener noreferrer"
              >{{ plugin.repository }} <ExternalLink class="size-3.5" /></a>
              <span v-if="official"> · Official</span>
            </dd>
            <dt>Package</dt>
            <dd><code>{{ plugin.package }}</code>{{ plugin.credentialProvider ? ' · Credential provider' : '' }}</dd>
            <dt>Bundle SHA-256</dt>
            <dd class="select-all font-mono text-xs">
              {{ plugin.bundleSha256 }}
            </dd>
          </dl>
          <Button
            size="sm"
            variant="outline"
            @click="emit('versions')"
          >
            All versions
          </Button>
        </section>
      </div>
    </DialogContent>
  </Dialog>
</template>
