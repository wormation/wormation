<script setup lang="ts">
import { computed, onUnmounted, ref, shallowRef } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, packageClient } from '@/api/client'
import StatusBadge from '@/components/StatusBadge.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { useConfirm } from '@/composables/useConfirm'
import { formatTime } from '@/flow/runview'
import type { PackageReleaseKey, ReviewPackageDependenciesResponse } from '@/gen/wormation/v1/flow_package_pb'
import { formatPackageVersion } from '@/lib/packageVersion'
import { useAuthStore } from '@/stores/auth'

const props = defineProps<{
  release: PackageReleaseKey
  blocked: boolean
  initial?: ReviewPackageDependenciesResponse
}>()
const emit = defineEmits<{ close: [] }>()
const auth = useAuthStore()
const confirm = useConfirm()
const name = `${props.release.packageName}@${formatPackageVersion(props.release.version)}`
const groups = [
  { key: 'packages', label: 'Other packages', hint: 'These releases depend on this version.' },
  { key: 'drafts', label: 'Flow drafts', hint: 'Change the package version in each draft and save it.' },
  { key: 'revisions', label: 'Saved revisions', hint: 'Review these versions in each flow’s version history.' },
  { key: 'callers', label: 'Caller runs', hint: 'These runs reference this release. Review their history separately in the calling flow.' },
  { key: 'active', label: 'Active runs', hint: 'Wait for these package runs to finish, then refresh.' },
  { key: 'completed', label: 'Completed runs', hint: 'Package runs across all deployments, oldest first. Cleanup applies only to this page.' },
  { key: 'private', label: 'Private previews', hint: 'Private previews expire automatically. Their details are hidden.' },
]
const page = shallowRef(props.initial)
const offset = ref(0)
const error = ref('')
const loading = ref(false)
const busy = ref(false)
const request = new AbortController()
const visible = computed(() => groups.filter(group => page.value?.counts[group.key]))
const selected = computed(() => groups.find(group => group.key === page.value?.group))

async function load(group = '', start = 0) {
  if (loading.value) return
  loading.value = true
  error.value = ''
  try {
    const result = await packageClient.reviewPackageDependencies(
      { release: props.release, group, offset: start }, { signal: request.signal },
    )
    page.value = result
    offset.value = start
  } catch (cause) {
    page.value = undefined
    if (!request.signal.aborted) error.value = errorMessage(cause)
  } finally {
    loading.value = false
  }
}

async function cleanUp() {
  const review = page.value
  if (busy.value || loading.value || !auth.administrator || review?.group !== 'completed' || !review.items.length) return
  const runIds = review.items.map(item => item.runId)
  const count = runIds.length
  busy.value = true
  try {
    const label = `${count} package ${count === 1 ? 'execution' : 'executions'}`
    const accepted = await confirm({
      title: `Delete ${label} permanently?`,
      message: `This overrides retention for the listed ${count === 1 ? 'run' : 'runs'} of ${name}. Inputs, outputs, logs and retry options will be lost. Active runs, caller runs and statistics stay available. This cannot be undone.`,
      confirmLabel: 'Delete permanently',
      destructive: true,
    })
    if (!accepted || request.signal.aborted || page.value !== review) return
    const result = await packageClient.cleanUpPackageExecutions({
      release: props.release, runIds, offset: offset.value, confirm: true, ignoreRetention: true,
    })
    toast.success(`Deleted ${result.deleted} package ${result.deleted === 1 ? 'execution' : 'executions'}.`)
    page.value = undefined
    if (!request.signal.aborted) await load()
  } catch (cause) {
    page.value = undefined
    error.value = errorMessage(cause)
  } finally {
    busy.value = false
  }
}

if (!page.value) void load()
onUnmounted(() => request.abort())
</script>

<template>
  <Dialog
    open
    @update:open="value => { if (!value && !busy) emit('close') }"
  >
    <DialogContent
      class="max-h-[90dvh] grid-cols-1 overflow-auto text-sm sm:max-w-3xl"
      :show-close-button="!busy"
    >
      <DialogHeader class="pe-5 text-left">
        <DialogTitle class="wrap-anywhere">
          {{ blocked && visible.length ? 'Cannot delete' : 'Dependencies for' }} {{ name }}
        </DialogTitle>
        <DialogDescription>
          {{ visible.length ? 'Each group below prevents release deletion. Select a group to review its records.' : 'Review references across all deployments of this version.' }}
        </DialogDescription>
      </DialogHeader>
      <p
        v-if="error"
        role="alert"
        class="text-destructive"
      >
        {{ error }}
      </p>
      <p
        v-else-if="!page"
        role="status"
      >
        Checking dependencies…
      </p>
      <p
        v-else-if="!visible.length"
        role="status"
      >
        No dependencies or execution history remain. You can delete this version after deprecation.
      </p>
      <div
        v-else
        class="grid gap-4 sm:grid-cols-[11rem_minmax(0,1fr)]"
      >
        <div class="flex flex-wrap content-start gap-1 sm:flex-col">
          <Button
            v-for="group in visible"
            :key="group.key"
            size="sm"
            :variant="page.group === group.key ? 'secondary' : 'ghost'"
            :aria-pressed="page.group === group.key"
            class="justify-between sm:w-full"
            :disabled="busy"
            :aria-disabled="loading"
            @click="load(group.key)"
          >
            {{ group.label }}
            <span class="tabular-nums">{{ page.counts[group.key].toLocaleString() }}</span>
          </Button>
        </div>
        <div
          class="min-w-0 space-y-3"
          :aria-busy="loading"
        >
          <p
            v-if="loading"
            role="status"
          >
            Checking dependencies…
          </p>
          <p class="text-muted-foreground">
            {{ !page.items.length && page.group !== 'private' ? 'No records remain on this page. Refresh to see the current list.' : selected?.hint }}
          </p>
          <ul
            v-if="page.items.length"
            :key="`${page.group}-${offset}`"
            :aria-label="selected?.label"
            class="max-h-[40dvh] divide-y overflow-y-auto border-y"
            tabindex="0"
          >
            <li
              v-for="(item, index) in page.items"
              :key="item.runId || index"
              class="space-y-1 py-2 pe-2 wrap-anywhere"
            >
              <div class="flex flex-wrap items-center justify-between gap-1">
                <RouterLink
                  v-if="item.flowId"
                  class="font-medium text-primary-text underline"
                  :to="{ name: 'flow', params: { id: item.flowId }, query: { run: item.runId || undefined } }"
                >
                  {{ item.name }}{{ item.revision ? ` · Revision ${item.revision}` : '' }}
                </RouterLink>
                <strong v-else>{{ item.name }}</strong>
                <StatusBadge
                  v-if="item.status"
                  :status="item.status"
                />
              </div>
              <div class="flex flex-wrap gap-x-3 text-xs text-muted-foreground">
                <time
                  v-if="item.createdAt"
                  :datetime="item.createdAt"
                >{{ formatTime(item.createdAt) }}</time>
                <span v-if="['active', 'completed', 'packages'].includes(page.group)">Deployment {{ item.deployment }}</span>
                <span v-if="item.entry">Entry: {{ item.entry }}</span>
              </div>
              <code
                v-if="item.runId"
                class="block text-xs text-muted-foreground"
              >{{ item.runId }}</code>
              <RouterLink
                v-if="item.parentFlowId && item.parentRunId"
                class="text-xs text-primary-text underline"
                :to="{ name: 'flow', params: { id: item.parentFlowId }, query: { run: item.parentRunId } }"
              >
                Called by {{ item.parentName }}
              </RouterLink>
            </li>
          </ul>
          <div
            v-if="offset || page.nextOffset !== undefined"
            class="flex items-center justify-between"
          >
            <Button
              size="sm"
              variant="outline"
              :disabled="busy || loading || !offset"
              @click="load(page.group, Math.max(0, offset - 20))"
            >
              Previous
            </Button>
            <span v-if="page.items.length">{{ offset + 1 }}–{{ offset + page.items.length }}</span>
            <Button
              size="sm"
              variant="outline"
              :disabled="busy || loading || page.nextOffset === undefined"
              @click="load(page.group, page.nextOffset)"
            >
              Next
            </Button>
          </div>
        </div>
      </div>
      <DialogFooter>
        <Button
          variant="outline"
          :disabled="busy || loading"
          @click="load()"
        >
          Refresh
        </Button>
        <Button
          v-if="auth.administrator && page?.group === 'completed' && page.items.length"
          variant="destructive"
          :disabled="busy || loading"
          @click="cleanUp"
        >
          Clean up {{ page.items.length }} {{ page.items.length === 1 ? 'execution' : 'executions' }}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
