<script setup lang="ts">
import { ArrowLeft, ChevronLeft, ChevronRight, Download, RefreshCw } from '@lucide/vue'
import { computed, ref, shallowRef, watch } from 'vue'

import { errorMessage, flowClient, versionClient } from '@/api/client'
import { notifyError } from '@/lib/errorNotifications'
import StatusBadge from '@/components/StatusBadge.vue'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import FlowIcon from '@/flow/FlowIcon.vue'
import { formatTime } from '@/flow/runview'
import {
  PublishedDependencyRelation,
  PublishedDependencyStatus,
  PublishedTriggerStatus,
  type ListPublishedFleetResponse,
  type PublishedFleetEntry,
} from '@/gen/wormation/v1/flow_pb'
import { downloadJson } from '@/lib/download'
import { useAuthStore } from '@/stores/auth'

type FlowHealthState = { kind: 'loading' }
  | { kind: 'error'; message: string }
  | { kind: 'ready'; page: ListPublishedFleetResponse }

const auth = useAuthStore()
const tenant = computed(() => auth.user?.tenantId)
const pageIndex = ref(0)
const cursors = ref([''])
const cursor = computed(() => cursors.value[pageIndex.value] ?? '')
const revision = ref(0)
const state = shallowRef<FlowHealthState>({ kind: 'loading' })
const exporting = ref(false)
const loadingDetails = ref(new Set<string>())

const triggerLabels: Record<PublishedTriggerStatus, string> = {
  [PublishedTriggerStatus.UNSPECIFIED]: 'Unknown',
  [PublishedTriggerStatus.READY]: 'Ready',
  [PublishedTriggerStatus.ON_DEMAND]: 'On demand',
  [PublishedTriggerStatus.INACTIVE]: 'Inactive',
  [PublishedTriggerStatus.UNREGISTERED]: 'Registration missing',
  [PublishedTriggerStatus.AWAITING_POLL]: 'Awaiting first poll',
  [PublishedTriggerStatus.POLLING]: 'Polling',
  [PublishedTriggerStatus.OVERDUE]: 'Poll overdue',
  [PublishedTriggerStatus.FAILED]: 'Poll failed',
  [PublishedTriggerStatus.CONNECTING]: 'Connecting',
  [PublishedTriggerStatus.DISCONNECTED]: 'Disconnected',
}
const dependencyLabels: Record<PublishedDependencyStatus, string> = {
  [PublishedDependencyStatus.UNSPECIFIED]: 'Unknown',
  [PublishedDependencyStatus.READY]: 'Ready',
  [PublishedDependencyStatus.DYNAMIC]: 'Dynamic target',
  [PublishedDependencyStatus.INVALID]: 'Invalid target',
  [PublishedDependencyStatus.MISSING]: 'Missing target',
  [PublishedDependencyStatus.UNPUBLISHED]: 'Unpublished target',
  [PublishedDependencyStatus.INACTIVE]: 'Inactive target',
  [PublishedDependencyStatus.MISSING_TRIGGER]: 'Required trigger missing',
  [PublishedDependencyStatus.ARCHIVED]: 'Archived target',
}
const relations: Record<PublishedDependencyRelation, string> = {
  [PublishedDependencyRelation.UNSPECIFIED]: 'Flow reference',
  [PublishedDependencyRelation.EXECUTE_FLOW]: 'Execute Flow',
  [PublishedDependencyRelation.AGENT_TOOL]: 'Agent tool',
  [PublishedDependencyRelation.ERROR_FLOW]: 'Error flow',
  [PublishedDependencyRelation.PACKAGE_ENTRY]: 'Package entry',
}

watch(tenant, () => {
  cursors.value = ['']
  pageIndex.value = 0
})
watch([tenant, cursor, revision], async ([, afterFlowId], _, onCleanup) => {
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  state.value = { kind: 'loading' }
  try {
    const page = await flowClient.listPublishedFleet({ afterFlowId }, { signal: controller.signal })
    if (!controller.signal.aborted) state.value = { kind: 'ready', page }
  } catch (error) {
    if (!controller.signal.aborted) state.value = { kind: 'error', message: errorMessage(error) }
  }
}, { immediate: true })

function nextPage() {
  if (state.value.kind !== 'ready' || !state.value.page.nextAfterFlowId) return
  cursors.value[pageIndex.value + 1] = state.value.page.nextAfterFlowId
  pageIndex.value++
}

async function moreDetails(row: PublishedFleetEntry) {
  if (row.nextDetailOffset === undefined || loadingDetails.value.has(row.id)) return
  const requestedTenant = tenant.value
  const requestedCursor = cursor.value
  loadingDetails.value.add(row.id)
  try {
    const { flows: [extra] } = await flowClient.listPublishedFleet({ flowId: row.id, detailOffset: row.nextDetailOffset })
    if (!extra || tenant.value !== requestedTenant || cursor.value !== requestedCursor || state.value.kind !== 'ready') return
    if (extra.version !== row.version) {
      revision.value++
      return
    }
    const page = state.value.page
    state.value = {
      kind: 'ready',
      page: { ...page, flows: page.flows.map((flow) => flow === row ? { ...extra, facts: [...row.facts, ...extra.facts] } : flow) },
    }
  } catch (error) {
    if (tenant.value === requestedTenant && cursor.value === requestedCursor) {
      notifyError('Could not load more published flow details', { error })
    }
  } finally {
    loadingDetails.value.delete(row.id)
  }
}

async function exportPublishedFlows() {
  exporting.value = true
  try {
    const { bundleJson } = await versionClient.exportBundle({ publishedFleet: true })
    downloadJson(bundleJson, 'wormation-published-fleet.bundle.json')
  } catch (error) {
    notifyError('Could not export published flows', { error })
  } finally {
    exporting.value = false
  }
}
</script>

<template>
  <div class="h-full overflow-auto">
    <section class="mx-auto max-w-6xl space-y-5 px-4 py-6 sm:px-8">
      <header class="flex flex-wrap items-start justify-between gap-4">
        <div>
          <h1 class="text-2xl font-semibold">
            Flow health
          </h1>
          <p class="mt-1 text-sm text-muted-foreground">
            Check activation, trigger health, dependencies, and recent production activity for published flows, including inactive ones.
          </p>
        </div>
        <div class="flex flex-wrap gap-2">
          <Button
            variant="outline"
            as-child
          >
            <RouterLink :to="{ name: 'flows' }"><ArrowLeft /> Flows</RouterLink>
          </Button>
          <Button
            variant="outline"
            :disabled="state.kind === 'loading'"
            @click="revision++"
          >
            <RefreshCw class="size-4" />
            Refresh
          </Button>
          <Button
            v-if="auth.editor"
            variant="outline"
            :disabled="exporting"
            @click="exportPublishedFlows"
          >
            <Download class="size-4" />
            Export published flows
          </Button>
        </div>
      </header>

      <p
        v-if="state.kind === 'loading'"
        role="status"
        class="py-4 text-sm text-muted-foreground"
      >
        Loading published workflows…
      </p>
      <p
        v-else-if="state.kind === 'error'"
        role="alert"
        class="py-4 text-sm text-destructive"
      >
        {{ state.message }}
      </p>
      <template v-else>
        <p
          v-if="!state.page.flows.length"
          class="border-t py-5 text-sm text-muted-foreground"
        >
          No published workflows on this page.
        </p>
        <ul
          v-else
          class="divide-y border-y"
        >
          <li
            v-for="row in state.page.flows"
            :key="row.id"
            class="py-4"
          >
            <details class="space-y-4">
              <summary class="cursor-pointer rounded-sm text-sm focus-visible:outline-2 focus-visible:outline-ring">
                <span class="ml-1 font-semibold">
                  <FlowIcon class="me-1.5 inline-block align-text-bottom" />{{ row.name }}
                </span>
                <span class="ml-2 whitespace-nowrap text-muted-foreground">Version {{ row.version }}</span>
                <Badge
                  class="ml-2"
                  :variant="row.active ? 'default' : 'secondary'"
                >
                  {{ row.active ? 'Active' : 'Inactive' }}
                </Badge>
                <Badge
                  v-if="row.triggerIssues"
                  class="ml-2"
                  variant="destructive"
                >
                  Trigger issues: {{ row.triggerIssues }}
                </Badge>
                <Badge
                  v-if="row.dependencyIssues"
                  class="ml-2"
                  variant="destructive"
                >
                  Dependency issues: {{ row.dependencyIssues }}
                </Badge>
                <span
                  v-if="!row.recentActivity"
                  class="ml-2 text-muted-foreground"
                >No production runs in 24 hours</span>
              </summary>
              <div class="flex flex-wrap items-center gap-x-4 gap-y-2 pl-4 text-sm">
                <RouterLink
                  :to="{ name: 'flow', params: { id: row.id } }"
                  class="text-primary underline-offset-4 hover:underline"
                >
                  Open workflow
                </RouterLink>
                <template v-if="row.lastRun">
                  <RouterLink
                    :to="{ name: 'flow', params: { id: row.id }, query: { run: row.lastRun.id } }"
                    class="text-primary underline-offset-4 hover:underline"
                  >
                    Last retained production run
                  </RouterLink>
                  <StatusBadge :status="row.lastRun.status" />
                  <span class="text-muted-foreground">{{ formatTime(row.lastRun.createdAt) }} (v{{ row.lastRun.version || '—' }})</span>
                </template>
                <span
                  v-else-if="row.lastRetainedActivity"
                  class="text-muted-foreground"
                >
                  Last recorded start: {{ formatTime(row.lastRetainedActivity) }}
                </span>
              </div>
              <ul class="ml-4 divide-y rounded-md border text-sm">
                <li
                  v-for="({ detail }, index) in row.facts"
                  :key="index"
                  class="flex flex-wrap items-start gap-x-4 gap-y-1 px-3 py-2"
                >
                  <template v-if="detail.case === 'trigger'">
                    <span class="w-24 shrink-0 text-muted-foreground">Trigger</span>
                    <span>{{ detail.value.nodeType }} ({{ detail.value.nodeId }})</span>
                    <span class="font-medium">{{ triggerLabels[detail.value.status] ?? 'Unknown' }}</span>
                    <span
                      v-if="detail.value.lastAttemptAt"
                      class="text-muted-foreground"
                    >Last checked {{ formatTime(detail.value.lastAttemptAt) }}</span>
                    <span
                      v-if="detail.value.nextAt"
                      class="text-muted-foreground"
                    >Next {{ formatTime(detail.value.nextAt) }}</span>
                  </template>
                  <template v-else-if="detail.case === 'dependency'">
                    <span class="w-24 shrink-0 text-muted-foreground">Dependency</span>
                    <span>{{ relations[detail.value.relation] ?? 'Flow reference' }}<template v-if="detail.value.nodeId"> ({{ detail.value.nodeId }})</template></span>
                    <span v-if="detail.value.targetName || detail.value.targetId">{{ detail.value.targetName || detail.value.targetId }}</span>
                    <span class="font-medium">{{ dependencyLabels[detail.value.status] ?? 'Unknown' }}</span>
                  </template>
                  <template v-else-if="detail.case === 'model'">
                    <span class="w-24 shrink-0 text-muted-foreground">Model</span>
                    <span>{{ detail.value.nodeType }} ({{ detail.value.nodeId }})</span>
                    <span class="font-medium">{{ detail.value.model || 'Provider default' }}</span>
                  </template>
                  <template v-else-if="detail.case === 'nodeType'">
                    <span class="w-24 shrink-0 text-muted-foreground">{{ detail.value.integration ? 'Integration' : 'Node type' }}</span>
                    <span>{{ detail.value.nodeType }}</span>
                    <span class="text-muted-foreground">× {{ detail.value.count }}</span>
                  </template>
                </li>
              </ul>
              <Button
                v-if="row.nextDetailOffset !== undefined"
                class="ml-4"
                variant="outline"
                :disabled="loadingDetails.has(row.id)"
                @click="moreDetails(row)"
              >
                More details
              </Button>
            </details>
          </li>
        </ul>
        <nav
          v-if="pageIndex || state.page.nextAfterFlowId"
          aria-label="Published flows pages"
          class="flex justify-end gap-2"
        >
          <Button
            variant="outline"
            :disabled="!pageIndex"
            @click="pageIndex--"
          >
            <ChevronLeft class="size-4" />
            Previous
          </Button>
          <Button
            variant="outline"
            :disabled="!state.page.nextAfterFlowId"
            @click="nextPage"
          >
            Next
            <ChevronRight class="size-4" />
          </Button>
        </nav>
      </template>
    </section>
  </div>
</template>
