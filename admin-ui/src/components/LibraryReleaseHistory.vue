<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { Archive, Download, FilePenLine, Trash2 } from '@lucide/vue'
import { computed, nextTick, ref, useId, useTemplateRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { errorMessage, packageClient } from '@/api/client'
import PackageReleaseContracts from '@/components/PackageReleaseContracts.vue'
import PackageDeploymentHistory from '@/components/PackageDeploymentHistory.vue'
import { Button } from '@/components/ui/button'
import { useConfirm } from '@/composables/useConfirm'
import { useLibraryPage } from '@/composables/useLibraryPage'
import FlowRowMenu from '@/flow/FlowRowMenu.vue'
import { warnDevelopmentLinks } from '@/lib/download'
import type { PackageReleaseKey } from '@/gen/wormation/v1/flow_package_pb'
import { formatPackageVersion, packageContentsLabel } from '@/lib/packageVersion'

const props = defineProps<{ packageName: string; canEdit: boolean; hasDraft?: boolean }>()
const emit = defineEmits<{ changed: [packageName: string] }>()
const router = useRouter()
const route = useRoute()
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
const actionError = ref<{ digest: string; message: string }>()
const { items, nextOffset, pending, error, load, restart } = useLibraryPage(async (offset, signal) => {
  const page = await packageClient.listPackageReleases({
    packageName: props.packageName, offset, hideUnused: hideUnused.value,
    visibleVersion: typeof route.query.version === 'string' ? route.query.version : '',
  }, { signal })
  if (!signal.aborted) hidden.value = page.hiddenCount
  return { items: page.releases, nextOffset: page.nextOffset }
})
void load()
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

function seedDraft(release: PackageReleaseKey, edit = false) {
  return act(release, async () => {
    const { packageName, version } = release
    try {
      if (!props.hasDraft) await packageClient.seedPackageDraft({ packageName, version })
    } catch (failure) {
      if (ConnectError.from(failure).code !== Code.AlreadyExists) throw failure
    }
    await router.push({ name: 'package-draft', params: { name: packageName },
      query: { hideUnused: route.query.hideUnused, ...(edit ? { version, digest: release.digest } : {}) } })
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
    const name = `${release.packageName}@${formatPackageVersion(release.version)}`
    if (!await confirm({
      title: 'Delete package release?',
      message: `Delete ${name} from this Library? Its installed flows will be removed if the release is unused.`,
      confirmLabel: 'Delete release',
      destructive: true,
    })) return
    await packageClient.deletePackageRelease({ release })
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
  return [
    ...(!deprecated ? [{ label: 'Edit deployed version', icon: FilePenLine, run: () => seedDraft(release, true), disabled }] : []),
    { label: 'Export release', icon: Download, run: () => exportRelease(release), disabled },
    ...(props.hasDraft === false
      ? [{ label: 'Create draft from release', icon: FilePenLine, run: () => seedDraft(release), disabled }]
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
    class="mb-4 rounded-md border bg-muted/40 px-3 py-3 sm:px-4"
  >
    <h3
      :id="`${id}-heading`"
      ref="heading"
      tabindex="-1"
      class="text-sm font-semibold"
    >
      Release history<span class="sr-only"> for {{ packageName }}</span>
    </h3>
    <div class="my-2 flex items-center gap-3 text-sm">
      <label class="flex items-center gap-2">
        <input
          type="checkbox"
          :checked="hideUnused"
          @change="toggleUnused"
        >
        Hide unused versions
      </label>
      <template v-if="hideUnused">
        <span class="text-muted-foreground">{{ hidden }} hidden</span>
        <button
          class="text-primary underline"
          @click="toggleUnused"
        >
          Show all
        </button>
      </template>
    </div>
    <ul
      v-if="items.length"
      class="mt-2 divide-y border-y"
    >
      <template
        v-for="item in items"
        :key="item.release?.digest"
      >
        <li
          v-if="item.release"
          :aria-label="formatPackageVersion(item.release.version)"
          class="space-y-2 py-2"
        >
          <div class="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
            <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
              <span class="font-mono text-sm font-medium">{{ formatPackageVersion(item.release.version) }}</span>
              <span
                v-if="item.deprecated"
                class="rounded-sm border px-1.5 py-0.5 text-xs text-muted-foreground"
              >Deprecated</span>
              <span class="text-xs text-muted-foreground">{{ packageContentsLabel(item.memberCount, item.entries.length) }}</span>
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
                :label="`Actions for ${formatPackageVersion(item.release.version)}`"
                :actions="actions(item.release, item.deprecated)"
              />
            </div>
          </div>
          <div :id="`${id}-${item.release.digest}`">
            <div
              v-if="openDetails.has(item.release.digest)"
              class="space-y-3 rounded-md border bg-background p-3"
            >
              <h4 class="text-sm font-semibold">
                {{ item.title }}
              </h4>
              <p
                v-if="item.description"
                class="max-w-prose text-sm text-muted-foreground [overflow-wrap:anywhere]"
              >
                {{ item.description }}
              </p>
              <PackageReleaseContracts :release="item" />
              <PackageDeploymentHistory
                :release="item.release"
                :editable="canEdit && !item.deprecated"
                @restored="load(); emit('changed', packageName)"
              />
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
