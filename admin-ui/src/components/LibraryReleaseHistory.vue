<script setup lang="ts">
import { Archive, Download, FilePenLine, Network, Trash2 } from '@lucide/vue'
import { computed, nextTick, ref, shallowRef, useId, useTemplateRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { errorMessage, packageClient } from '@/api/client'
import PackageReleaseContracts from '@/components/PackageReleaseContracts.vue'
import PackageDeploymentHistory from '@/components/PackageDeploymentHistory.vue'
import PackageDependencies from '@/components/PackageDependencies.vue'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { useConfirm } from '@/composables/useConfirm'
import { useLibraryPage } from '@/composables/useLibraryPage'
import { editDeployedVersionLabel, usePackageDraftNavigation } from '@/composables/usePackageDraftNavigation'
import FlowRowMenu from '@/flow/FlowRowMenu.vue'
import { warnDevelopmentLinks } from '@/lib/download'
import type { LibraryPackageSummary, PackageReleaseKey, ReviewPackageDependenciesResponse } from '@/gen/wormation/v1/flow_package_pb'
import { packageColor } from '@/lib/packageIdentity'
import { formatPackageVersion, packageContentsLabel } from '@/lib/packageVersion'

const props = defineProps<{ packageName: string; canEdit: boolean; hasDraft?: boolean; summary?: LibraryPackageSummary }>()
const emit = defineEmits<{ changed: [packageName: string] }>()
const router = useRouter()
const route = useRoute()
const openDraft = usePackageDraftNavigation(name => emit('changed', name))
const hideUnused = computed(() => route.query.hideUnused === '1')
const hidden = ref(0)
function toggleUnused() {
  void router.replace({ query: { ...route.query, hideUnused: hideUnused.value ? undefined : '1' } })
}
const confirm = useConfirm()
const heading = useTemplateRef<HTMLHeadingElement>('heading')
const id = useId()
const openDetails = ref(new Set<string>())
const busy = ref(false)
const review = shallowRef<{ release: PackageReleaseKey; blocked: boolean; page?: ReviewPackageDependenciesResponse }>()
const actionError = ref<{ digest: string; message: string }>()
const { items, nextOffset, pending, error, load, restart } = useLibraryPage(async (offset, signal) => {
  const page = await packageClient.listPackageReleases({
    packageName: props.packageName, offset, hideUnused: hideUnused.value,
    visibleVersion: typeof route.query.version === 'string' ? route.query.version : '',
  }, { signal })
  if (!signal.aborted) hidden.value = page.hiddenCount
  return { items: page.releases, nextOffset: page.nextOffset }
})
void load().then(() => {
  // Show what the package does without another click.
  const wanted = items.value.find(({ release }) => release?.version === route.query.version)
    ?? items.value.find(({ deprecated }) => !deprecated)
  if (wanted?.release) openDetails.value.add(wanted.release.digest)
})
watch([hideUnused, () => route.query.version], () => { void restart() })

function toggleDetails(digest: string) {
  if (!openDetails.value.delete(digest)) openDetails.value.add(digest)
}

async function act(release: PackageReleaseKey, work: () => Promise<void>) {
  if (busy.value || pending.value) return
  busy.value = true
  actionError.value = undefined
  try {
    await work()
  } catch (failure) {
    actionError.value = { digest: release.digest, message: errorMessage(failure) }
  } finally {
    busy.value = false
  }
}

function exportRelease(release: PackageReleaseKey) {
  return act(release, async () => {
    const history = await packageClient.listPackageDeployments({ release })
    if ((history.deployments[0]?.number ?? 1) > 1 && !await confirm({
      title: 'Export original release?',
      message: 'This file contains the original release. Local deployment changes stay in this tenant.',
      confirmLabel: 'Export original release',
    })) return
    const { artifact } = await packageClient.exportPackage({ packageName: release.packageName, version: release.version })
    warnDevelopmentLinks(new TextDecoder().decode(artifact))
    const url = URL.createObjectURL(new Blob([new Uint8Array(artifact)], { type: 'application/json' }))
    const link = document.createElement('a')
    link.href = url
    link.download = `${release.packageName.replace('/', '-')}-${formatPackageVersion(release.version)}.wormation-package.json`
    link.click()
    URL.revokeObjectURL(url)
  })
}

function deprecate(release: PackageReleaseKey) {
  return act(release, async () => {
    await packageClient.deprecatePackage({ packageName: release.packageName, version: release.version })
    items.value = items.value.map((item) => item.release?.digest === release.digest ? { ...item, deprecated: true } : item)
    emit('changed', release.packageName)
    toast.success('Release marked deprecated')
  })
}

function deleteRelease(release: PackageReleaseKey) {
  return act(release, async () => {
    const page = await packageClient.reviewPackageDependencies({ release })
    if (Object.keys(page.counts).length) {
      review.value = { release, blocked: true, page }
      return
    }
    const name = `${release.packageName}@${formatPackageVersion(release.version)}`
    if (!await confirm({
      title: 'Delete package release?',
      message: `Delete ${name} from this Library? Its installed flows will be removed if the release is unused.`,
      confirmLabel: 'Delete release',
      destructive: true,
    })) return
    try {
      await packageClient.deletePackageRelease({ release })
    } catch (failure) {
      // Another editor or run can pin the release after preflight.
      review.value = { release, blocked: true }
      throw failure
    }
    openDetails.value.delete(release.digest)
    items.value = items.value.filter((item) => item.release?.digest !== release.digest)
    if (nextOffset.value !== undefined) nextOffset.value -= 1
    emit('changed', release.packageName)
    toast.success(`Deleted ${name}`)
    await nextTick()
    heading.value?.focus()
  })
}

function actions(release: PackageReleaseKey, deprecated: boolean) {
  const disabled = busy.value || pending.value
  const open = (mode: 'edit' | 'create') => act(release, () => openDraft(mode === 'edit'
    ? { mode, release, hasDraft: !!props.hasDraft }
    : { mode, release, deprecated }))
  return [
    ...(!deprecated ? [{ label: editDeployedVersionLabel, icon: FilePenLine, run: () => open('edit'), disabled }] : []),
    { label: 'Export release', icon: Download, run: () => exportRelease(release), disabled },
    { label: 'Show dependencies', icon: Network, run: () => { review.value = { release, blocked: false } }, disabled },
    ...(props.hasDraft === false
      ? [{ label: 'Create draft from release', icon: FilePenLine, run: () => open('create'), disabled }]
      : []),
    deprecated
      ? { label: 'Delete release', icon: Trash2, run: () => deleteRelease(release), disabled, destructive: true }
      : { label: 'Deprecate', icon: Archive, run: () => deprecate(release), disabled },
  ]
}
</script>

<template>
  <section
    :aria-labelledby="`${id}-heading`"
    class="animate-in border-t bg-muted/30 px-4 pt-4 pb-2 duration-200 fade-in slide-in-from-top-1 motion-reduce:animate-none sm:px-5"
    :style="{ '--package-color': packageColor(packageName) }"
  >
    <div class="mb-3 flex flex-wrap items-center gap-x-4 gap-y-2 text-sm">
      <h4
        :id="`${id}-heading`"
        ref="heading"
        tabindex="-1"
        class="me-auto font-semibold"
      >
        Release history<span class="sr-only"> for {{ packageName }}</span>
      </h4>
      <template v-if="hideUnused">
        <span class="text-muted-foreground">{{ hidden }} hidden</span>
        <button
          type="button"
          class="text-primary-text underline"
          @click="toggleUnused"
        >
          Show all
        </button>
      </template>
      <label class="flex items-center gap-2">
        <input
          type="checkbox"
          class="accent-primary"
          :checked="hideUnused"
          @change="toggleUnused"
        >
        Hide unused versions
      </label>
    </div>
    <ul
      v-if="items.length"
    >
      <template
        v-for="item in items"
        :key="item.release?.digest"
      >
        <li
          v-if="item.release"
          :aria-label="formatPackageVersion(item.release.version)"
          class="release relative pb-4 pl-7"
          :class="{ current: item.release.version === summary?.latestAvailable?.version }"
        >
          <div class="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
            <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
              <span
                class="text-lg leading-8 font-semibold tabular-nums"
                :class="{ 'text-muted-foreground': item.deprecated }"
              >{{ formatPackageVersion(item.release.version) }}</span>
              <Badge
                v-if="item.deprecated"
                variant="outline"
                class="text-muted-foreground"
              >
                Deprecated
              </Badge>
              <Badge
                v-else-if="item.release.version === summary?.latestAvailable?.version"
                class="latest"
              >
                Latest
              </Badge>
              <span class="text-sm text-muted-foreground">{{ packageContentsLabel(item.memberCount, item.entries.length) }}</span>
            </div>
            <div class="flex items-center gap-1">
              <Button
                size="sm"
                variant="ghost"
                :aria-expanded="openDetails.has(item.release.digest)"
                :aria-controls="`${id}-${item.release.digest}`"
                @click="toggleDetails(item.release.digest)"
              >
                {{ openDetails.has(item.release.digest) ? 'Hide details' : 'View details' }}
                <span class="sr-only"> for {{ formatPackageVersion(item.release.version) }}</span>
              </Button>
              <FlowRowMenu
                v-if="canEdit"
                toolbar
                :label="`Actions for ${formatPackageVersion(item.release.version)}`"
                :actions="actions(item.release, item.deprecated)"
              />
            </div>
          </div>
          <div :id="`${id}-${item.release.digest}`">
            <div
              v-if="openDetails.has(item.release.digest)"
              class="space-y-5 pt-2 pb-3"
            >
              <div
                v-if="item.title !== summary?.title || item.description !== summary.description"
                class="max-w-prose space-y-1 text-sm wrap-anywhere"
              >
                <p
                  v-if="item.title !== summary?.title"
                  class="font-medium"
                >
                  {{ item.title }}
                </p>
                <p v-if="item.description !== summary?.description">
                  {{ item.description }}
                </p>
              </div>
              <!-- Reviewing a restore needs the full width for its bindings. -->
              <div class="grid gap-x-8 gap-y-5 xl:not-has-[[data-restore-review]]:grid-cols-[minmax(0,1fr)_18rem]">
                <PackageReleaseContracts :release="item" />
                <PackageDeploymentHistory
                  :release="item.release"
                  :editable="canEdit && !item.deprecated"
                  @restored="load(); emit('changed', packageName)"
                />
              </div>
            </div>
          </div>
          <p
            v-if="actionError?.digest === item.release.digest"
            role="alert"
            class="text-sm text-destructive"
          >
            {{ actionError.message }}
          </p>
        </li>
      </template>
    </ul>
    <PackageDependencies
      v-if="review"
      :key="review.release.digest"
      :release="review.release"
      :blocked="review.blocked"
      :initial="review.page"
      @close="review = undefined"
    />
    <p
      v-if="pending"
      role="status"
      class="mt-2 text-sm text-muted-foreground"
    >
      Loading releases…
    </p>
    <div
      v-else-if="error"
      class="mt-2 flex flex-wrap items-center gap-2"
    >
      <p
        role="alert"
        class="text-sm text-destructive"
      >
        {{ error }}
      </p>
      <Button
        size="sm"
        variant="outline"
        @click="load(nextOffset)"
      >
        Retry releases
      </Button>
    </div>
    <p
      v-else-if="!items.length && nextOffset === undefined"
      class="mt-2 text-sm text-muted-foreground"
    >
      No installed releases.
    </p>
    <Button
      v-else-if="nextOffset !== undefined"
      size="sm"
      variant="outline"
      class="mt-3"
      :disabled="busy"
      @click="load(nextOffset)"
    >
      More releases
    </Button>
  </section>
</template>

<style scoped>
/* A rail through all versions, newest first. */
.release::before {
  content: '';
  position: absolute;
  inset-block: 0;
  left: 0.3125rem;
  border-left: 2px solid var(--border);
}
.release:first-child::before {
  top: 1rem;
}
.release:last-child::before {
  bottom: auto;
  height: 1rem;
}
.release:only-child::before {
  display: none;
}
.release::after {
  content: '';
  position: absolute;
  top: 0.625rem;
  left: 0;
  width: 0.75rem;
  height: 0.75rem;
  border: 2px solid var(--muted-foreground);
  border-radius: 999px;
  background: var(--background);
}
.release.current::after {
  border-color: var(--package-color);
  background: var(--package-color);
  box-shadow: 0 0 0 4px color-mix(in oklab, var(--package-color) 20%, transparent);
}
.latest {
  color: var(--foreground);
  background: color-mix(in oklab, var(--package-color) 20%, var(--background));
}
</style>
