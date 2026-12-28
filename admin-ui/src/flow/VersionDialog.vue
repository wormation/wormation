<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { toast } from 'vue-sonner'

import JsonView from '@/components/JsonView.vue'
import { formatJson } from '@/lib/jsonHighlight'
import { errorMessage, versionClient } from '@/api/client'
import RetentionPolicy from '@/components/RetentionPolicy.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import SimpleSelect from '@/components/SimpleSelect.vue'
import type { Flow } from '@/gen/wormation/v1/flow_pb'
import type { CompareVersionsResponse, VersionEntry } from '@/gen/wormation/v1/version_pb'
import { formatTime } from './runview'
import PendingApprovalRuns from './PendingApprovalRuns.vue'
import RevisionCleanup from './RevisionCleanup.vue'

const props = defineProps<{
  flowId: string
  draftVersion: bigint
  publishedVersion: bigint
  mode: 'history' | 'publish'
  canRestore: boolean
  canCleanUp?: boolean
}>()
const emit = defineEmits<{ restored: [Flow]; published: [Flow] }>()
const open = defineModel<boolean>('open', { required: true })
const versions = ref<VersionEntry[]>([])
const nextBefore = ref(0n)
const selected = ref<string>()
const diff = ref<CompareVersionsResponse>()
const error = ref('')
const saving = ref(false)
const loading = ref(false)
const comparing = ref(false)
const reviewing = ref(false)
const cleanup = computed(() => reviewing.value && props.canCleanUp && props.mode === 'history')
const target = computed(() => props.mode === 'publish' ? props.draftVersion : BigInt(selected.value ?? '0'))
const source = computed(() => props.mode === 'publish' ? props.publishedVersion : props.draftVersion)
const publicationVersion = computed(() => source.value === target.value ? target.value + 1n : target.value)
const changedZone = computed(() => {
  const value = diff.value
  return value && (props.mode === 'publish' || (value.fromTimezone && value.toTimezone))
    && value.fromTimezone !== value.toTimezone
})
const changedGroups = computed(() => {
  const value = diff.value
  if (!value) return []
  const nodes = props.mode === 'publish'
    ? value.changedNodes.map(({ nodeId, fields }) => ({
        nodeId,
        fields: fields.filter((change) => change.field !== 'position'),
      }))
    : value.changedNodes
  return [{ nodeId: 'Flow settings', fields: value.fields }, ...nodes]
    .filter((group) => group.fields.length)
})
const hasChanges = computed(() => {
  const value = diff.value
  return value && (value.addedNodes.length || value.removedNodes.length || changedGroups.value.length
    || changedZone.value
    || value.addedEdges.length || value.removedEdges.length || value.edgeOrderChanged || value.nodeOrderChanged)
})

async function load(before: bigint, signal?: AbortSignal) {
  loading.value = true
  try {
    const response = await versionClient.listVersions({ flowId: props.flowId, before }, { signal })
    if (signal?.aborted || !open.value) return
    versions.value = before ? [...versions.value, ...response.versions] : response.versions
    nextBefore.value = response.nextBefore
    const previous = versions.value.find((version) => version.version < props.draftVersion)
    if (!selected.value && previous) selected.value = previous.version.toString()
  } catch (cause) {
    if (!signal?.aborted) error.value = errorMessage(cause)
  } finally {
    if (!signal?.aborted) loading.value = false
  }
}

watch([open, () => props.flowId, () => props.mode], () => {
  reviewing.value = false
})

watch([open, cleanup, () => props.flowId, () => props.mode], ([shown, cleaning], _, onCleanup) => {
  if (!shown || cleaning) return
  const request = new AbortController()
  onCleanup(() => request.abort())
  selected.value = undefined
  versions.value = []
  nextBefore.value = 0n
  error.value = ''
  if (props.mode === 'history') void load(0n, request.signal)
})

watch([open, source, target, cleanup, () => props.flowId], async ([shown, fromVersion, toVersion, cleaning], _, onCleanup) => {
  const request = new AbortController()
  onCleanup(() => request.abort())
  diff.value = undefined
  comparing.value = false
  if (!shown || cleaning || toVersion === 0n) return
  comparing.value = true
  try {
    const value = await versionClient.compareVersions({
      flowId: props.flowId, fromVersion, toVersion, publicationReview: props.mode === 'publish',
    }, { signal: request.signal })
    if (!request.signal.aborted) diff.value = value
  } catch (cause) {
    if (!request.signal.aborted) {
      error.value = `${errorMessage(cause)} Refresh history if this revision has expired.`
    }
  } finally {
    if (!request.signal.aborted) comparing.value = false
  }
})

async function apply() {
  saving.value = true
  error.value = ''
  try {
    const expectedDraftVersion = props.draftVersion
    if (props.mode === 'publish') {
      const { flow } = await versionClient.publishFlow({
        flowId: props.flowId, expectedDraftVersion, expectedPublishedVersion: props.publishedVersion,
        expectedTimezone: diff.value?.toTimezone || undefined,
      })
      if (flow) emit('published', flow)
      toast.success(`Published version ${flow?.publishedVersion ?? expectedDraftVersion}`)
    } else {
      const { flow } = await versionClient.restoreVersion({ flowId: props.flowId, expectedDraftVersion, version: target.value })
      if (flow) emit('restored', flow)
      toast.success('Restored as a new draft')
    }
    open.value = false
  } catch (cause) {
    error.value = props.mode === 'publish'
      ? `${errorMessage(cause)} Reopen Publish to review the latest changes.`
      : `${errorMessage(cause)} Refresh history if this revision has expired.`
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="max-h-[90vh] overflow-auto sm:max-w-3xl">
      <DialogHeader>
        <DialogTitle>{{ cleanup ? 'Clean up revisions' : mode === 'publish' ? `Publish version ${publicationVersion}` : 'Version history' }}</DialogTitle>
        <DialogDescription v-if="mode === 'publish'">
          Review the changes before publishing. Active triggers will use this version immediately.
        </DialogDescription>
        <DialogDescription v-else-if="cleanup">
          Manual cleanup ignores retention settings, including unlimited retention.
          The draft, published version and revisions needed by active calls stay available.
        </DialogDescription>
        <DialogDescription v-else>
          Compare a saved version with the current draft. Restoring creates a new draft.
        </DialogDescription>
      </DialogHeader>
      <RevisionCleanup
        v-if="cleanup && open"
        :key="flowId"
        :flow-id="flowId"
        @back="reviewing = false"
      />
      <div
        v-else-if="mode === 'history'"
        class="space-y-2"
      >
        <RetentionPolicy
          :flow-id="flowId"
          compact
        />
        <Button
          v-if="canCleanUp"
          size="sm"
          variant="outline"
          :disabled="saving || loading"
          @click="error = ''; reviewing = true"
        >
          Clean up revisions
        </Button>
        <Button
          v-if="error"
          variant="outline"
          @click="selected = undefined; error = ''; load(0n)"
        >
          Refresh history
        </Button>
        <SimpleSelect
          v-model="selected"
          aria-label="Version to compare"
          :options="versions.map((version) => ({
            value: version.version.toString(),
            label: `Version ${version.version} · ${version.message || version.name} · ${formatTime(version.createdAt)}`,
          }))"
          placeholder="Choose a version"
        />
        <Button
          v-if="nextBefore"
          variant="outline"
          size="sm"
          :disabled="loading"
          @click="load(nextBefore)"
        >
          Load older versions
        </Button>
      </div>
      <p
        v-if="!cleanup && error"
        role="alert"
        class="text-sm text-destructive"
      >
        {{ error }}
      </p>
      <p
        v-if="!cleanup && (loading || comparing)"
        class="text-sm text-muted-foreground"
      >
        Loading versions…
      </p>
      <section
        v-if="!cleanup && diff"
        aria-label="Version diff"
        class="space-y-3 text-sm"
      >
        <p>{{ source ? `Version ${source}` : 'Unpublished' }} → Version {{ mode === 'publish' ? publicationVersion : target }}</p>
        <div v-if="mode === 'publish'">
          <p>Pending approvals: {{ diff.pendingApprovals ?? 'Unavailable' }}. Waiting executions keep their original revisions.</p>
          <PendingApprovalRuns
            v-if="diff.pendingApprovals"
            :flow-id="flowId"
          />
        </div>
        <template v-if="diff.toTimezone && (mode === 'publish' || changedZone)">
          <p>
            {{ mode === 'publish' ? 'Flow time zone' : 'Published time zone' }}:
            <template v-if="diff.fromTimezone && diff.fromTimezone !== diff.toTimezone">
              {{ diff.fromTimezone }} →
            </template>
            {{ diff.toTimezone }}
          </p>
          <p
            v-for="schedule in diff.schedules"
            :key="schedule.nodeId"
          >
            {{ schedule.nodeId }} · {{ schedule.timezone }} ·
            {{ schedule.nextAt ? `Next occurrence: ${schedule.nextAt}` : 'No future occurrence' }}
          </p>
        </template>
        <p
          v-if="!hasChanges"
          class="text-muted-foreground"
        >
          {{ mode === 'publish' ? 'No changes to review.' : 'No changes between these versions.' }}
        </p>
        <p v-if="diff.addedNodes.length">
          Added nodes: {{ diff.addedNodes.join(', ') }}
        </p>
        <p v-if="diff.removedNodes.length">
          Removed nodes: {{ diff.removedNodes.join(', ') }}
        </p>
        <p v-if="diff.nodeOrderChanged">
          Node order changed.
        </p>
        <p v-if="diff.edgeOrderChanged">
          Connection order changed.
        </p>
        <ul
          v-if="diff.addedEdges.length || diff.removedEdges.length"
          class="space-y-1"
        >
          <li
            v-for="(edge, index) in diff.addedEdges"
            :key="`added-${index}`"
          >
            Added connection: {{ edge.from }}:{{ edge.fromPort }} → {{ edge.to }}:{{ edge.toPort }}
          </li>
          <li
            v-for="(edge, index) in diff.removedEdges"
            :key="`removed-${index}`"
          >
            Removed connection: {{ edge.from }}:{{ edge.fromPort }} → {{ edge.to }}:{{ edge.toPort }}
          </li>
        </ul>
        <details
          v-for="group in changedGroups"
          :key="group.nodeId"
          class="rounded border p-2"
          open
        >
          <summary class="cursor-pointer font-medium">
            {{ group.nodeId }}
          </summary>
          <dl
            v-for="change in group.fields"
            :key="change.field"
            class="mt-2 border-t pt-2"
          >
            <dt>{{ change.field }}</dt>
            <dd class="grid gap-2 sm:grid-cols-2">
              <div class="flex gap-1.5 rounded bg-muted p-2">
                <span aria-label="Before">−</span>
                <JsonView
                  v-if="change.beforeJson"
                  class="min-w-0 whitespace-pre-wrap break-all"
                  :text="formatJson(change.beforeJson)"
                />
                <span v-else>(absent)</span>
              </div>
              <div class="flex gap-1.5 rounded bg-muted p-2">
                <span aria-label="After">+</span>
                <JsonView
                  v-if="change.afterJson"
                  class="min-w-0 whitespace-pre-wrap break-all"
                  :text="formatJson(change.afterJson)"
                />
                <span v-else>(absent)</span>
              </div>
            </dd>
          </dl>
        </details>
      </section>
      <DialogFooter v-if="!cleanup">
        <Button
          variant="ghost"
          :disabled="saving"
          @click="open = false"
        >
          Close
        </Button>
        <Button
          v-if="mode === 'publish' || canRestore"
          :disabled="saving || !diff || (source === target && (mode === 'history' || !hasChanges))"
          @click="apply"
        >
          {{ mode === 'publish' ? 'Confirm publish' : 'Restore as draft' }}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
