<script setup lang="ts">
import { RefreshCw, TriangleAlert } from '@lucide/vue'
import { computed, onMounted, onUnmounted, ref } from 'vue'

import { errorMessage, systemClient } from '@/api/client'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import { useConfirm } from '@/composables/useConfirm'
import { useFlowStore } from '@/stores/flows'
import { WorkerBackendStatus, WorkerCredentialKeyStatus, type ListWorkersResponse, type WorkerRegistration } from '@/gen/wormation/v1/system_pb'

const controller = new AbortController()
const directory = ref<ListWorkersResponse>()
const workers = computed(() => directory.value?.workers)
const incompatible = computed(() => workers.value?.some(w => w.online && !w.pauseSupported))
const protocolBlocker = computed(() => {
  const current = directory.value
  if (!current?.globallyPaused) return 'Choose Pause all to stop new workflow claims.'
  const online = current.workers.filter(worker => worker.online)
  if (online.some(worker => !worker.pauseSupported || !worker.pluginProtocols.includes(current.supportedPluginProtocol))) {
    return `Every online worker must report pause support and plugin protocol ${current.supportedPluginProtocol}. Check the worker versions below.`
  }
  if (online.some(worker => worker.outstandingClaims !== 0)) return 'Waiting for workers to finish claimed jobs.'
  if (online.some(worker => worker.reportStale)) return 'Waiting for workers to report their pause status.'
  return ''
})
const confirm = useConfirm()
const flows = useFlowStore()
const catalogError = ref('')
const refreshingCatalog = ref(false)

async function refreshCatalog() {
  refreshingCatalog.value = true
  try {
    await flows.loadNodeTypes(true)
    catalogError.value = ''
  } catch (failure) {
    catalogError.value = `Protocol activated. Could not refresh node types. ${errorMessage(failure)}`
  } finally {
    refreshingCatalog.value = false
  }
}

const changing = ref(false)
const mutationError = ref('')
const options = { signal: controller.signal, timeoutMs: 8_000 }
let refresh: ReturnType<typeof setInterval>
const error = ref('')
const loading = ref(false)

const keyStatusLabels: Record<WorkerCredentialKeyStatus, string> = {
  [WorkerCredentialKeyStatus.UNSPECIFIED]: 'Not reported',
  [WorkerCredentialKeyStatus.MISSING]: 'Missing private key',
  [WorkerCredentialKeyStatus.MATCHES_SERVER]: 'Matches server',
  [WorkerCredentialKeyStatus.DIFFERS_FROM_SERVER]: 'Key mismatch',
  [WorkerCredentialKeyStatus.NO_SERVER_KEY]: 'Server key missing',
}

const mixedBuilds = computed(() => {
  const online = workers.value?.filter((worker) => worker.online) ?? []
  const versions = new Set(online.map((worker) => worker.version))
  const commits = new Set(online.flatMap((worker) => worker.buildCommit ? [worker.buildCommit] : []))
  return versions.size > 1 || commits.size > 1
})

async function load() {
  if (loading.value) return
  loading.value = true
  error.value = ''
  try {
    directory.value = await systemClient.listWorkers({}, options)
  } catch (failure) {
    if (!controller.signal.aborted) error.value = errorMessage(failure)
  } finally {
    loading.value = false
  }
}

function processing(worker: WorkerRegistration) {
  if (!worker.pauseSupported) return 'Unsupported'
  if (!directory.value?.globallyPaused && !worker.individuallyPaused) return 'Enabled'
  if (worker.reportStale && !worker.outstandingClaims) return 'Awaiting report'
  return worker.outstandingClaims ? `Draining (${worker.outstandingClaims})` : 'Paused'
}

async function change(action: () => Promise<unknown>, failureLabel = 'Could not change workflow processing.') {
  changing.value = true
  mutationError.value = ''
  try {
    await action()
  } catch (failure) {
    mutationError.value = `${failureLabel} ${errorMessage(failure)}`
  } finally {
    await load()
    changing.value = false
  }
}

async function updateProtocol() {
  const target = directory.value?.supportedPluginProtocol
  if (!target || changing.value || protocolBlocker.value) return
  changing.value = true
  const approved = await confirm({
    title: `Activate plugin protocol ${target}?`,
    message: 'Confirm the database and plugin artifacts are backed up, incoming traffic and scheduling are paused, jobs have drained, and only upgraded replicas have access after deployment credential rotation. This enables versioned nodes across all tenants. Downgrading requires restoring the backup. Global pause will stay on.',
    confirmLabel: 'Update protocol',
    destructive: true,
  })
  if (!approved || controller.signal.aborted) {
    changing.value = false
    return
  }
  await change(async () => {
    await systemClient.activatePluginProtocol({ target }, options)
    await refreshCatalog()
  }, 'Could not update plugin protocol.')
}

function toggle(worker: WorkerRegistration) {
  return change(() => systemClient.setWorkerPause({
    instanceId: worker.instanceId, paused: !worker.individuallyPaused,
  }, options))
}

async function bulk(action: 'Pause all' | 'Resume all' | 'End global pause only') {
  const paused = action === 'Pause all'
  const clearIndividual = action === 'Resume all'
  const count = directory.value?.individualPauses ?? 0
  const message = paused
    ? 'Stop new workflow claims across all tenants. Claimed runs can still start or finish. New runs can queue, the backlog may grow and callers may time out. Parents waiting for queued children may need a resume.'
    : `${clearIndividual ? 'Clear' : 'Keep'} ${count} individual pause${count === 1 ? '' : 's'}. Eligible workers can pick up queued runs immediately.`
  changing.value = true
  if (!await confirm({ title: `${action}?`, message, confirmLabel: action }) || controller.signal.aborted) {
    changing.value = false
    return
  }
  await change(() => systemClient.setInstallationPause({ paused, clearIndividual }, options))
}

onMounted(() => {
  void load()
  refresh = setInterval(() => {
    if (!changing.value && directory.value?.pauseControls) void load()
  }, 5000)
})
onUnmounted(() => {
  clearInterval(refresh)
  controller.abort()
})
</script>

<template>
  <section class="mx-auto max-w-7xl space-y-5 p-5">
    <header class="flex flex-wrap items-start justify-between gap-3">
      <div>
        <h1 class="text-2xl font-semibold">
          Workers
        </h1>
        <p class="mt-1 max-w-prose text-sm text-muted-foreground">
          Compare worker builds and credential key status. Workers running older builds that
          don’t report their version are not listed.
        </p>
      </div>
      <Button
        size="sm"
        variant="outline"
        :disabled="loading || changing"
        @click="mutationError = ''; load()"
      >
        <RefreshCw aria-hidden="true" />
        Refresh
      </Button>
    </header>
    <Alert
      v-if="mutationError"
      variant="destructive"
    >
      <TriangleAlert aria-hidden="true" />
      <AlertDescription>{{ mutationError }}</AlertDescription>
    </Alert>

    <Alert v-if="catalogError">
      <TriangleAlert aria-hidden="true" />
      <AlertDescription>
        {{ catalogError }}
        <Button
          variant="outline"
          size="sm"
          :disabled="refreshingCatalog"
          @click="refreshCatalog"
        >
          Retry loading node types
        </Button>
      </AlertDescription>
    </Alert>
    <Alert
      v-if="error"
      variant="destructive"
    >
      <TriangleAlert aria-hidden="true" />
      <AlertDescription>Could not load worker registrations. Displayed reports may be stale. {{ error }}</AlertDescription>
    </Alert>
    <div
      v-if="directory?.pauseControls"
      class="space-y-2 rounded-lg border p-4 text-sm"
    >
      <div class="flex flex-wrap items-center gap-2">
        <strong class="mr-auto">Global pause: {{ directory.globallyPaused ? 'On' : 'Off' }}</strong>
        <Button
          v-if="!directory.globallyPaused"
          size="sm"
          variant="outline"
          :disabled="changing || loading || !!error || incompatible"
          @click="bulk('Pause all')"
        >
          Pause all
        </Button>
        <Button
          v-if="directory.globallyPaused && directory.individualPauses"
          size="sm"
          variant="outline"
          :disabled="changing || loading || !!error"
          @click="bulk('End global pause only')"
        >
          End global pause only
        </Button>
        <Button
          v-if="directory.globallyPaused || directory.individualPauses"
          size="sm"
          :disabled="changing || loading || !!error"
          @click="bulk('Resume all')"
        >
          Resume all
        </Button>
      </div>
      <p v-if="directory.globallyPaused">
        End the global pause before resuming an individual worker. New runs may accumulate across all tenants.
      </p>
      <p
        v-if="incompatible"
        role="alert"
        class="text-destructive"
      >
        Some online workers cannot enforce pauses. Upgrade all workers before pausing.
      </p>
    </div>
    <section
      v-if="directory?.supportedPluginProtocol"
      class="space-y-2 border-y py-3 text-sm"
      aria-label="Plugin protocol"
    >
      <div class="flex flex-wrap items-center gap-3">
        <strong>Plugin protocol</strong>
        <span role="status">Active: {{ directory.activePluginProtocol }}</span>
        <span class="mr-auto text-muted-foreground">Server supports up to {{ directory.supportedPluginProtocol }}</span>
        <Button
          v-if="directory.activePluginProtocol !== directory.supportedPluginProtocol"
          size="sm"
          :disabled="changing || loading || !!error || !!protocolBlocker"
          @click="updateProtocol"
        >
          Update protocol
        </Button>
      </div>
      <template v-if="directory.activePluginProtocol !== directory.supportedPluginProtocol">
        <p>Back up the installation and complete the rollout first. Compatible workers can stay online while paused.</p>
        <p role="status">
          {{ protocolBlocker || 'Worker checks passed. Update protocol will verify that all running jobs have finished.' }}
        </p>
      </template>
    </section>
    <Alert
      v-if="mixedBuilds"
      class="border-warning/40 bg-warning/10"
    >
      <TriangleAlert aria-hidden="true" />
      <AlertDescription class="text-foreground">
        Online workers are running different builds. A flow may work on one worker and fail on another.
      </AlertDescription>
    </Alert>
    <p
      v-if="loading && !workers"
      role="status"
      class="text-sm text-muted-foreground"
    >
      Loading workers…
    </p>
    <p
      v-if="workers?.length === 0"
      role="status"
      class="rounded-lg border p-4 text-sm text-muted-foreground"
    >
      No workers have reported in the past 24 hours.
    </p>
    <template v-if="workers?.length">
      <div class="overflow-hidden rounded-lg border">
        <Table class="min-w-[960px] whitespace-normal">
          <caption class="sr-only">
            Registered workers
          </caption>
          <TableHeader class="bg-muted/40">
            <TableRow>
              <TableHead
                scope="col"
                class="w-[20%]"
              >
                Worker ID
              </TableHead>
              <TableHead
                scope="col"
                class="w-[12%]"
              >
                Version
              </TableHead>
              <TableHead
                scope="col"
                class="w-[10%]"
              >
                Status
              </TableHead>
              <TableHead
                v-if="directory?.pauseControls"
                scope="col"
              >
                Workflow claims
              </TableHead>
              <TableHead
                scope="col"
                class="w-[15%] whitespace-normal"
              >
                Credential key
              </TableHead>
              <TableHead
                scope="col"
                class="whitespace-normal"
              >
                Queue / execution store
              </TableHead>
              <TableHead
                scope="col"
                class="whitespace-normal"
              >
                Last seen
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            <TableRow
              v-for="worker in workers"
              :key="worker.instanceId"
            >
              <th
                scope="row"
                class="p-2 text-left align-middle font-medium wrap-anywhere"
              >
                <code class="text-xs">{{ worker.workerId }}</code>
                <span
                  v-if="worker.instanceId !== worker.workerId"
                  class="block text-xs text-muted-foreground"
                >{{ worker.instanceId }}</span>
              </th>
              <TableCell class="align-middle wrap-anywhere whitespace-normal">
                {{ worker.version }}
                <code
                  v-if="worker.buildCommit"
                  :title="worker.buildCommit"
                  class="block text-xs text-muted-foreground"
                >{{ worker.buildCommit.slice(0, 12) }}</code>
                <span
                  v-if="directory?.supportedPluginProtocol"
                  class="block text-xs text-muted-foreground"
                >Plugin protocols: {{ worker.pluginProtocols.join(', ') || 'Not reported' }}</span>
              </TableCell>
              <TableCell>
                <Badge :variant="worker.online ? 'secondary' : 'outline'">
                  <span
                    v-if="worker.online"
                    class="size-1.5 rounded-full bg-success"
                    aria-hidden="true"
                  />
                  {{ worker.online ? 'Online' : 'Offline' }}
                </Badge>
              </TableCell>
              <TableCell
                v-if="directory?.pauseControls"
                class="space-y-1 text-xs"
              >
                <div class="font-medium">
                  {{ processing(worker) }}
                </div>
                <div
                  v-if="worker.pauseSupported"
                  class="text-muted-foreground"
                >
                  {{ [directory.globallyPaused && 'Global', worker.individuallyPaused && 'Individual'].filter(Boolean).join(' + ') }}
                </div>
                <div
                  v-if="worker.reportStale"
                  class="text-muted-foreground"
                >
                  Stale report
                </div>
                <Button
                  v-if="worker.online && worker.pauseSupported"
                  size="sm"
                  variant="outline"
                  :disabled="changing || loading || !!error || (worker.individuallyPaused ? directory.globallyPaused : incompatible)"
                  @click="toggle(worker)"
                >
                  {{ worker.individuallyPaused ? 'Resume' : 'Pause' }}
                </Button>
              </TableCell>
              <TableCell class="align-middle whitespace-normal">
                <Badge
                  v-if="worker.online"
                  :variant="worker.credentialKeyStatus === WorkerCredentialKeyStatus.MATCHES_SERVER ? 'secondary' : 'outline'"
                  class="h-auto whitespace-normal"
                >
                  {{ keyStatusLabels[worker.credentialKeyStatus] ?? keyStatusLabels[WorkerCredentialKeyStatus.UNSPECIFIED] }}
                </Badge>
                <span
                  v-else
                  class="text-muted-foreground"
                >—</span>
              </TableCell>
              <TableCell class="text-xs text-muted-foreground wrap-anywhere whitespace-normal">
                <span class="block break-all whitespace-normal">{{ worker.queueBackend ?? 'Not reported' }} / {{ worker.executionStore ?? 'Not reported' }}</span>
                <Badge
                  v-if="worker.online && worker.backendStatus === WorkerBackendStatus.DIFFERS_FROM_SERVER"
                  variant="destructive"
                >
                  Backend mismatch
                </Badge>
              </TableCell>
              <TableCell class="text-xs text-muted-foreground wrap-anywhere whitespace-normal">
                <time :datetime="worker.lastSeenAt">
                  {{ new Date(worker.lastSeenAt).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'medium' }) }}
                </time>
              </TableCell>
            </TableRow>
          </TableBody>
        </Table>
      </div>
      <p class="text-xs text-muted-foreground">
        Status reflects the last successful refresh. Offline registrations are shown for 24 hours after their last heartbeat.
      </p>
    </template>
  </section>
</template>
