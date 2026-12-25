<script setup lang="ts">
import UpdateStatus from '@/components/UpdateStatus.vue'
import { Activity, Database, RefreshCw, Wrench } from '@lucide/vue'
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { RouterLink } from 'vue-router'

import { errorMessage, systemClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import type { GetSystemStatusResponse } from '@/gen/wormation/v1/system_pb'
import { formatBytes } from '@/lib/bytes'

const refreshIntervalMs = 15_000
const controller = new AbortController()
const snapshot = ref<GetSystemStatusResponse>()
const refreshedAt = ref<Date>()
const refreshing = ref(false)
const error = ref('')
let timer: number | undefined

const number = new Intl.NumberFormat()
const percent = new Intl.NumberFormat(undefined, { style: 'percent', maximumFractionDigits: 1 })

const configuration = computed(() => snapshot.value?.configuration)
const queue = computed(() => snapshot.value?.queue)
const configurationReady = computed(() => {
  const status = configuration.value
  return status?.serverCredentialKeyConfigured && status.onlineWorkers > 0n
    && status.workersMissingCredentialKey === 0n && status.workersMismatchedCredentialKey === 0n
    && status.workersWithoutCredentialKeyReport === 0n
})

function formatPercent(value: number | undefined): string {
  return value === undefined ? 'Unavailable' : percent.format(value / 100)
}

const databaseMetrics = computed(() => {
  const db = snapshot.value?.database
  if (!db) return []
  return [
    { label: 'Database', value: db.name },
    { label: 'PostgreSQL version', value: db.serverVersion },
    { label: 'Database size', value: formatBytes(db.sizeBytes) },
    { label: 'Connections to this database', value: number.format(db.connections) },
    { label: 'Committed transactions', value: number.format(db.committedTransactions) },
    { label: 'Rolled-back transactions', value: number.format(db.rolledBackTransactions) },
    { label: 'Shared buffer hit rate', value: formatPercent(db.bufferHitPercent) },
  ]
})

async function refresh() {
  if (refreshing.value) return
  refreshing.value = true
  try {
    snapshot.value = await systemClient.getSystemStatus({}, {
      signal: controller.signal,
      timeoutMs: 8_000,
    })
    refreshedAt.value = new Date()
    error.value = ''
  } catch (failure) {
    if (controller.signal.aborted) return
    snapshot.value = undefined
    refreshedAt.value = undefined
    error.value = errorMessage(failure)
  } finally {
    refreshing.value = false
  }
}

onMounted(() => {
  void refresh()
  timer = window.setInterval(() => {
    if (!document.hidden) void refresh()
  }, refreshIntervalMs)
})
onUnmounted(() => {
  window.clearInterval(timer)
  controller.abort()
})
</script>

<template>
  <section class="p-5">
    <div class="mx-auto max-w-5xl space-y-6">
      <header class="flex flex-wrap items-start justify-between gap-4">
        <div>
          <h1 class="text-2xl font-semibold">
            System overview
          </h1>
          <p class="mt-1 text-sm text-muted-foreground">
            Configuration checks, server resource usage, and database statistics.
          </p>
        </div>
        <div class="flex flex-wrap items-center gap-3">
          <p
            v-if="refreshedAt"
            class="text-xs text-muted-foreground"
          >
            Last refreshed
            <time
              class="tabular-nums"
              :datetime="refreshedAt.toISOString()"
            >{{ refreshedAt.toLocaleTimeString() }}</time>
          </p>
          <Button
            variant="outline"
            size="sm"
            :disabled="refreshing"
            @click="refresh"
          >
            <RefreshCw aria-hidden="true" /> Refresh
          </Button>
        </div>
      </header>
      <UpdateStatus overview />

      <p
        v-if="error"
        role="alert"
        class="rounded-md border border-destructive/30 p-3 text-sm text-destructive"
      >
        Could not load system metrics. {{ error }}
      </p>
      <p
        v-else-if="!snapshot"
        role="status"
        class="text-sm text-muted-foreground"
      >
        Loading system metrics…
      </p>
      <template v-else>
        <section
          v-if="queue"
          aria-labelledby="queue-title"
          class="overflow-hidden rounded-lg border"
        >
          <div class="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/40 p-4">
            <h2
              id="queue-title"
              class="font-semibold"
            >
              Queue &amp; execution
            </h2>
            <span
              class="text-sm"
              :class="{ 'text-destructive': !queue.healthy }"
            >{{ queue.healthy ? 'Connected' : queue.healthError ?? 'Unavailable' }}</span>
          </div>
          <dl class="grid grid-cols-2 gap-4 p-4 text-sm sm:grid-cols-5">
            <div
              v-for="(value, label) in {
                Queue: queue.queueBackend,
                'Event bus': queue.eventBus,
                'Execution store': queue.executionStore,
                'Ready runs': number.format(queue.queueDepth),
                'Pending dispatches': number.format(queue.outboxPending),
              }"
              :key="label"
            >
              <dt class="text-muted-foreground">
                {{ label }}
              </dt>
              <dd class="font-medium tabular-nums">
                {{ value }}
              </dd>
            </div>
          </dl>
          <p
            v-if="queue.workersMismatchedBackend > 0n"
            role="alert"
            class="border-t bg-destructive/5 p-4 text-sm font-medium text-destructive"
          >
            Online workers with a different queue or execution store: {{ number.format(queue.workersMismatchedBackend) }}.
            <RouterLink
              to="/admin/settings/workers"
              class="underline"
            >Review workers</RouterLink>
          </p>
        </section>
        <section
          aria-labelledby="configuration-title"
          class="overflow-hidden rounded-lg border"
        >
          <div class="flex flex-wrap items-start justify-between gap-2 border-b bg-muted/40 p-4">
            <div>
              <h2
                id="configuration-title"
                class="flex items-center gap-2 font-semibold"
              >
                <Wrench
                  aria-hidden="true"
                  class="size-4 text-primary-text"
                /> Configuration checks
              </h2>
              <p class="mt-1 text-sm text-muted-foreground">
                Worker connectivity and credential keys for this server replica.
              </p>
            </div>
            <RouterLink
              class="text-sm font-medium text-primary-text underline underline-offset-4"
              to="/admin/settings/workers"
            >
              View workers
            </RouterLink>
          </div>
          <p
            v-if="!configuration"
            class="p-4 text-sm text-muted-foreground"
          >
            Configuration checks are unavailable from this server. Try refreshing.
          </p>
          <p
            v-else-if="configurationReady"
            class="p-4 text-sm"
          >
            All online workers report a credential key that matches the server’s public key.
          </p>
          <ul
            v-else
            class="divide-y text-sm"
          >
            <li
              v-if="configuration.onlineWorkers === 0n"
              class="p-4"
            >
              <p class="font-medium">
                No workers are reporting online
              </p>
              <p class="mt-1 text-muted-foreground">
                Check that a worker is running and uses the same Wormation database. Older worker builds may not report.
              </p>
            </li>
            <li
              v-if="!configuration.serverCredentialKeyConfigured"
              class="p-4"
            >
              <p class="font-medium">
                Server credential public key is missing
              </p>
              <p class="mt-1 text-muted-foreground">
                To save credentials, set <code class="break-all">WORMATION_CREDENTIALS_PUBLIC_KEY</code>
                on the server and restart it. For an installation with saved credentials, use the existing key pair.
              </p>
            </li>
            <li
              v-if="configuration.workersMissingCredentialKey > 0n"
              class="p-4"
            >
              <p class="font-medium">
                {{ number.format(configuration.workersMissingCredentialKey) }}
                {{ configuration.workersMissingCredentialKey === 1n ? 'online worker has' : 'online workers have' }} no credential private key
              </p>
              <p class="mt-1 text-muted-foreground">
                Runs using saved credentials can fail on these workers. Set
                <code class="break-all">WORMATION_CREDENTIALS_PRIVATE_KEY_FILE</code> (or
                <code class="break-all">WORMATION_CREDENTIALS_PRIVATE_KEY</code>) to use the matching
                private key, then restart the affected workers.
              </p>
            </li>
            <li
              v-if="configuration.workersMismatchedCredentialKey > 0n"
              class="p-4"
            >
              <p class="font-medium">
                {{ number.format(configuration.workersMismatchedCredentialKey) }}
                {{ configuration.workersMismatchedCredentialKey === 1n ? 'online worker has' : 'online workers have' }} a mismatched credential key
              </p>
              <p class="mt-1 text-muted-foreground">
                Check that the server and all workers use the same key pair. Use the private key for the
                credentials you already saved, or finish the key rotation if one is in progress.
              </p>
            </li>
            <li
              v-if="configuration.workersWithoutCredentialKeyReport > 0n"
              class="p-4"
            >
              <p class="font-medium">
                {{ number.format(configuration.workersWithoutCredentialKeyReport) }}
                {{ configuration.workersWithoutCredentialKeyReport === 1n ? 'online worker hasn’t' : 'online workers haven’t' }} reported credential key status
              </p>
              <p class="mt-1 text-muted-foreground">
                Update these workers to a build that supports configuration checks.
              </p>
            </li>
          </ul>
        </section>

        <section
          aria-labelledby="server-process-title"
          class="overflow-hidden rounded-lg border"
        >
          <div class="border-b bg-muted/40 p-4">
            <h2
              id="server-process-title"
              class="flex items-center gap-2 font-semibold"
            >
              <Activity
                aria-hidden="true"
                class="size-4 text-primary-text"
              /> Server process
            </h2>
            <p class="mt-1 text-sm text-muted-foreground">
              Measurements from the Wormation server replica handling this request.
            </p>
          </div>
          <dl
            v-if="snapshot.server"
            class="grid divide-y sm:grid-cols-2 sm:divide-x sm:divide-y-0"
          >
            <div class="p-4">
              <dt class="text-sm text-muted-foreground">
                CPU usage
              </dt>
              <dd class="mt-1 text-2xl font-semibold tabular-nums">
                {{ formatPercent(snapshot.server.cpuUsagePercent) }}
              </dd>
              <dd class="mt-1 text-xs text-muted-foreground">
                Five-second sample; 100% equals one logical core.
              </dd>
            </div>
            <div class="p-4">
              <dt class="text-sm text-muted-foreground">
                Memory usage
              </dt>
              <dd class="mt-1 text-2xl font-semibold tabular-nums">
                {{ formatBytes(snapshot.server.residentMemoryBytes) }}
              </dd>
              <dd class="mt-1 text-xs text-muted-foreground">
                Resident memory (RSS).
              </dd>
            </div>
          </dl>
          <p
            v-else
            class="p-4 text-sm text-muted-foreground"
          >
            Server process metrics are unavailable.
          </p>
          <dl
            v-if="snapshot.plugins"
            class="border-t p-4"
          >
            <dt class="text-sm text-muted-foreground">
              Loaded plugins
            </dt>
            <dd class="mt-1 font-medium tabular-nums">
              {{ number.format(snapshot.plugins.loaded) }} loaded · limit {{ number.format(snapshot.plugins.limit) }} · {{ formatBytes(snapshot.plugins.compiledSizeBytes) }} compiled code
            </dd>
            <dd class="mt-1 text-xs text-muted-foreground">
              Plugins of all tenants on this replica. The limit rises to fit the plugins that are loaded together, up to 128. Compiled code can take less physical memory.
            </dd>
          </dl>
        </section>

        <section
          aria-labelledby="database-title"
          class="space-y-3"
        >
          <div>
            <h2
              id="database-title"
              class="flex items-center gap-2 font-semibold"
            >
              <Database
                aria-hidden="true"
                class="size-4 text-primary-text"
              /> PostgreSQL
            </h2>
            <p class="mt-1 text-sm text-muted-foreground">
              Statistics for the shared Wormation database.
            </p>
          </div>
          <dl
            v-if="snapshot.database"
            class="divide-y rounded-lg border"
          >
            <div
              v-for="{ label, value } in databaseMetrics"
              :key="label"
              class="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 px-4 py-2.5 text-sm"
            >
              <dt class="text-muted-foreground">
                {{ label }}
              </dt>
              <dd class="min-w-0 font-medium wrap-break-word tabular-nums">
                {{ value }}
              </dd>
            </div>
          </dl>
          <p
            v-else
            class="rounded-lg border p-4 text-sm text-muted-foreground"
          >
            PostgreSQL statistics are unavailable. Try refreshing.
          </p>
          <p
            v-if="snapshot.database?.statsResetAt"
            class="text-xs text-muted-foreground"
          >
            PostgreSQL statistics last reset
            <time :datetime="snapshot.database.statsResetAt">
              {{ new Date(snapshot.database.statsResetAt).toLocaleString() }}
            </time>.
          </p>
          <dl
            v-if="snapshot.pool"
            class="flex flex-wrap justify-between gap-x-4 gap-y-1 rounded-lg border px-4 py-2.5 text-sm"
          >
            <dt class="text-muted-foreground">
              Connection pool on this replica
            </dt>
            <dd class="font-medium tabular-nums">
              {{ snapshot.pool.openConnections }} open · {{ snapshot.pool.idleConnections }} idle · {{ snapshot.pool.maxConnections }} max
            </dd>
          </dl>
        </section>
      </template>
    </div>
  </section>
</template>
