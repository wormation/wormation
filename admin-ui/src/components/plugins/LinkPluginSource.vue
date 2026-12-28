<script setup lang="ts">
import { CircleCheck, CircleX, Copy } from '@lucide/vue'
import { computed, onUnmounted, ref, shallowRef } from 'vue'
import { errorMessage, pluginClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import {
  PluginDisposition, type ListCuratedPluginsResponse, type ListPluginSourcesResponse, type PluginOrigin, type PluginVersion,
} from '@/gen/wormation/v1/plugin_pb'
import type { PluginJob } from '@/lib/pluginFetch'
import PluginSourcePicker from './PluginSourcePicker.vue'

const props = defineProps<{
  plugin: PluginVersion
  job?: PluginJob
  catalog: ListPluginSourcesResponse
  curated?: ListCuratedPluginsResponse
}>()
const emit = defineEmits<{ close: []; linked: [installation: string]; refresh: [] }>()
const job = shallowRef(props.job)
const review = ref(false)
const accepted = ref(false)
const saving = ref(false)
const failure = ref('')
const copyStatus = ref('')
const controller = new AbortController()
onUnmounted(() => controller.abort())
const comparison = computed(() => job.value?.data.comparison)
const preview = computed(() => job.value?.data.preview)
const origin = computed(() => preview.value?.origin)
const disposition = computed(() => comparison.value?.disposition)
const linkable = computed(() => disposition.value === PluginDisposition.LINKABLE
  && comparison.value?.installation === props.plugin.installation
  && comparison.value.checks.length > 0 && comparison.value.checks.every(check => check.passed))
const title = computed(() => {
  if (disposition.value === PluginDisposition.ALREADY_LINKED) return 'Already linked'
  if (job.value && !linkable.value) return `Cannot link ${props.plugin.package}`
  if (job.value && !review.value) return 'This release matches your manual upload'
  return `Link ${props.plugin.package} to Marketplace`
})
function source(o: PluginOrigin) {
  if (o.sourceId) return `Git · ${props.catalog.sources.find(s => s.id === o.sourceId)?.name ?? o.sourceId} · ${o.repository}`
  return `${o.instanceName ? `${o.instanceName} · ${o.transport} · ${o.baseUrl}` : 'GitHub · github.com'}/${o.repository}`
}
function changeSource() {
  job.value = undefined
  accepted.value = review.value = false
  copyStatus.value = ''
}
async function copy(value: string) {
  try {
    await navigator.clipboard.writeText(value)
    copyStatus.value = 'Copied'
  } catch {
    copyStatus.value = 'Select the digest to copy it manually.'
  }
}
async function link() {
  if (!job.value || !linkable.value || !review.value || saving.value || failure.value
    || (job.value.data.sourceChange && !accepted.value)) return
  saving.value = true
  const { signal } = controller
  try {
    const { plugin } = await pluginClient.linkPluginSource({
      previewId: job.value.id, expectedInstallation: props.plugin.installation, acceptSourceChange: accepted.value,
    }, { signal })
    if (signal.aborted) return
    if (!plugin?.origin || plugin.installation !== props.plugin.installation) throw new Error('Could not confirm the link.')
    emit('linked', plugin.installation)
  } catch (error) {
    if (signal.aborted) return
    failure.value = `${errorMessage(error)} Check the refreshed Installed list before trying again.`
    emit('refresh')
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <Dialog
    :open="true"
    @update:open="open => { if (!open && !saving) emit('close') }"
  >
    <DialogContent
      class="flex max-h-[calc(100dvh-2rem)] flex-col gap-0 overflow-hidden p-0 text-sm [overflow-wrap:anywhere] sm:max-w-xl"
      :show-close-button="!saving"
    >
      <DialogHeader class="border-b py-4 pr-12 pl-5 text-left">
        <DialogTitle aria-live="polite">
          {{ title }}
        </DialogTitle>
        <DialogDescription>
          Installed package: {{ plugin.package }} · v{{ plugin.version }}
          <span v-if="plugin.nodeCount !== undefined && plugin.flowCount !== undefined">
            · {{ plugin.nodeCount }} nodes in {{ plugin.flowCount }} flows
          </span>
        </DialogDescription>
      </DialogHeader>
      <div class="min-h-0 space-y-4 overflow-y-auto overscroll-contain p-5">
        <PluginSourcePicker
          v-if="!job"
          :plugin="plugin"
          :catalog="catalog"
          :curated="curated"
          @verified="job = $event; review = true"
        />
        <template v-else-if="origin && comparison && preview">
          <p>
            <strong>{{ source(origin) }}</strong> · {{ origin.tag }}
            <br>{{ origin.signed ? 'Verified signature' : 'Unsigned' }}
          </p>
          <p v-if="disposition === PluginDisposition.DRIFT">
            The recorded source or release identity differs. Wormation cannot overwrite the recorded source.
          </p>
          <p v-if="comparison.recorded">
            Recorded: {{ source(comparison.recorded) }} · {{ comparison.recorded.tag }}
            · commit {{ comparison.recorded.commit }} · bundle {{ comparison.recorded.bundleDigest }}
            · repository ID {{ comparison.recorded.repositoryId }} · release ID {{ comparison.recorded.releaseId }}
            · asset ID {{ comparison.recorded.assetId }}
          </p>
          <template v-if="review || !linkable">
            <dl class="grid gap-x-3 gap-y-1 sm:grid-cols-[auto_1fr] [&_dt]:text-muted-foreground">
              <dt>Commit</dt>
              <dd class="font-mono text-xs">
                {{ origin.commit }}
              </dd>
              <template v-if="!origin.sourceId">
                <dt>Asset</dt><dd>{{ plugin.package }}-{{ plugin.version }}.wormation-plugin</dd>
              </template>
              <dt>Bundle SHA-256</dt>
              <dd>
                <code class="text-xs">{{ origin.bundleDigest }}</code>
                <Button
                  size="xs"
                  variant="ghost"
                  @click="copy(origin.bundleDigest)"
                >
                  <Copy /> Copy
                </Button>
                <span role="status">{{ copyStatus }}</span>
              </dd>
            </dl>
            <ul class="space-y-1.5 border-t pt-3">
              <li
                v-for="check in comparison.checks"
                :key="check.label"
                class="flex items-start gap-2"
                :class="{ 'text-destructive': !check.passed }"
              >
                <CircleCheck
                  v-if="check.passed"
                  class="mt-0.5 size-4 shrink-0 text-emerald-600 dark:text-emerald-400"
                />
                <CircleX
                  v-else
                  class="mt-0.5 size-4 shrink-0"
                />
                {{ check.label }}: {{ check.passed ? 'verified' : check.reason }}
              </li>
            </ul>
            <details class="text-xs">
              <summary class="cursor-pointer text-sm font-medium">
                Show details
              </summary>
              <p v-if="!origin.sourceId">
                Repository ID {{ origin.repositoryId }} · release ID {{ origin.releaseId }} · asset ID {{ origin.assetId }}
              </p>
              <p>Installed {{ plugin.credentialProvider ? 'contract' : 'component' }}: {{ comparison.installedDigest }}</p>
              <p>Release {{ plugin.credentialProvider ? 'contract' : 'component' }}: {{ preview.digest }}</p>
              <p>Installed manifest: {{ comparison.installedManifestDigest || 'Unavailable' }}</p>
              <p>Release manifest: {{ comparison.manifestDigest }}</p>
              <p>Preview expires {{ new Date(job.data.expiresAt).toLocaleString() }}.</p>
            </details>
            <p v-if="linkable">
              Wormation will check this source for updates. Your installed code, permissions and flows will stay unchanged.
            </p>
            <p v-else-if="!comparison.recorded">
              The uploaded package is unchanged. Choose a matching release.
            </p>
            <div
              v-if="linkable && job.data.sourceChange"
              class="space-y-2 rounded-md border border-warning p-3"
            >
              <p
                v-for="other in comparison.conflictingSources"
                :key="other.tag"
              >
                {{ other.tag }} uses {{ source(other) }}.
              </p>
              <label class="flex items-start gap-2">
                <input
                  v-model="accepted"
                  type="checkbox"
                  class="mt-0.5 size-4 shrink-0"
                  :disabled="saving"
                >
                I trust this different source for v{{ plugin.version }}.
              </label>
            </div>
          </template>
          <p v-else>
            Review this source to check for updates without reinstalling.
          </p>
        </template>
        <p
          v-if="failure"
          role="alert"
          class="text-destructive"
        >
          {{ failure }}
        </p>
      </div>
      <DialogFooter class="border-t p-4 sm:flex-wrap">
        <Button
          v-if="job && !comparison?.recorded && !failure"
          variant="ghost"
          :disabled="saving"
          @click="changeSource"
        >
          Change source
        </Button>
        <Button
          variant="outline"
          :disabled="saving"
          @click="emit('close')"
        >
          {{ failure || comparison?.recorded ? 'Close' : 'Cancel' }}
        </Button>
        <Button
          v-if="linkable && !review"
          @click="review = true"
        >
          Link existing installation
        </Button>
        <Button
          v-else-if="linkable && !failure"
          :disabled="saving || (job?.data.sourceChange && !accepted)"
          @click="link"
        >
          {{ saving ? 'Linking…' : 'Link source' }}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
