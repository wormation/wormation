<script setup lang="ts">
import { ChevronRight, Copy, RefreshCw, ShieldAlert } from '@lucide/vue'
import { refDebounced } from '@vueuse/core'
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { errorMessage, flowClient } from '@/api/client'
import SegmentedControl from '@/components/SegmentedControl.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import FlowOverview from '@/flow/FlowOverview.vue'
import WebhookProtectionBadge from '@/flow/WebhookProtectionBadge.vue'
import { webhookAuthentication, webhookUrl } from '@/flow/webhooks'
import { WebhookProtection, WebhookSource, type ListWebhookEndpointsResponse, type WebhookEndpoint } from '@/gen/wormation/v1/flow_pb'
import { notifyError } from '@/lib/errorNotifications'
import { useAuthStore } from '@/stores/auth'

type State = { kind: 'loading' }
  | { kind: 'error'; message: string }
  | { kind: 'ready'; page: ListWebhookEndpointsResponse }

const filters = [
  { value: 'all', label: 'All', protection: WebhookProtection.UNSPECIFIED },
  { value: 'open', label: 'Open', protection: WebhookProtection.OPEN },
  { value: 'protected', label: 'Protected', protection: WebhookProtection.PROTECTED },
  { value: 'unavailable', label: 'Unavailable', protection: WebhookProtection.UNAVAILABLE },
]

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const state = shallowRef<State>({ kind: 'loading' })
const revision = ref(0)
const openCount = ref<number>()

function queryText(name: string) {
  const value = route.query[name]
  return typeof value === 'string' ? value : ''
}
const search = computed(() => queryText('q'))
const after = computed(() => queryText('after'))
const filter = computed({
  get: () => filters.find(({ value }) => value === queryText('protection'))?.value ?? 'all',
  set: (value) => { void change({ protection: value === 'all' ? undefined : value }) },
})
const filtered = computed(() => !!search.value || filter.value !== 'all')

// Any other filter starts again at the first page.
function change(query: Record<string, string | undefined>) {
  return router.replace({ query: { ...route.query, after: undefined, ...query } })
}

const text = ref(search.value)
const typed = refDebounced(text, 250)
watch(typed, (value) => {
  const next = value.trim()
  if (route.name === 'flow-webhooks' && next !== search.value) void change({ q: next || undefined })
})
watch(search, (value) => {
  if (value !== text.value.trim()) text.value = value
})

watch([() => auth.user?.tenantId, search, filter, after, revision], async (_, __, onCleanup) => {
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  state.value = { kind: 'loading' }
  try {
    const page = await flowClient.listWebhookEndpoints({
      search: search.value,
      protection: filters.find(({ value }) => value === filter.value)?.protection,
      cursor: after.value,
    }, { signal: controller.signal })
    if (controller.signal.aborted) return
    state.value = { kind: 'ready', page }
    openCount.value = page.openCount
  } catch (error) {
    if (!controller.signal.aborted) state.value = { kind: 'error', message: errorMessage(error) }
  }
}, { immediate: true })

function flowLink(endpoint: WebhookEndpoint) {
  return { name: 'flow', params: { id: endpoint.flowId }, query: endpoint.nodeId ? { focusNode: endpoint.nodeId } : {} }
}

async function copy(endpoint: WebhookEndpoint) {
  try {
    await navigator.clipboard.writeText(webhookUrl(endpoint))
    toast.success('URL copied')
  } catch {
    notifyError('Could not copy the URL', { message: 'Check whether this browser allows clipboard access.' })
  }
}
</script>

<template>
  <FlowOverview :open-webhooks="openCount">
    <div class="flex flex-wrap items-start justify-between gap-4">
      <p class="max-w-prose text-sm text-muted-foreground">
        URLs that start published, active flows in this tenant. A reverse proxy or firewall can restrict access further.
      </p>
      <Button
        variant="outline"
        :disabled="state.kind === 'loading'"
        @click="revision++"
      >
        <RefreshCw /> Refresh
      </Button>
    </div>

    <div
      v-if="state.kind === 'ready' && state.page.openCount"
      role="status"
      class="flex flex-wrap items-center gap-3 rounded-md border border-warning p-3 text-sm"
    >
      <ShieldAlert
        class="size-4 shrink-0 text-warning"
        aria-hidden="true"
      />
      <span class="min-w-0 flex-1">
        {{ state.page.openCount === 1 ? '1 webhook accepts' : `${state.page.openCount} webhooks accept` }} requests without authentication.
      </span>
      <Button
        v-if="filter !== 'open'"
        size="sm"
        variant="outline"
        @click="filter = 'open'"
      >
        Show open
      </Button>
    </div>

    <div class="flex flex-wrap items-center gap-3">
      <Input
        v-model="text"
        type="search"
        class="w-full sm:w-72"
        maxlength="200"
        placeholder="Search path or flow…"
        aria-label="Search webhooks by path or flow"
      />
      <SegmentedControl
        v-model="filter"
        class="max-w-full flex-wrap"
        :options="filters"
        aria-label="Protection"
      />
    </div>

    <p
      v-if="state.kind === 'loading'"
      role="status"
      class="py-4 text-sm text-muted-foreground"
    >
      Loading webhooks…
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
        v-if="!state.page.endpoints.length"
        class="border-t py-5 text-sm text-muted-foreground"
      >
        {{ filtered || after ? 'No webhooks match these filters.'
          : 'No live webhooks. Add a Webhook trigger to a flow, publish the flow and switch on Active.' }}
      </p>
      <ul
        v-else
        aria-label="Webhooks"
        class="divide-y border-y text-sm"
      >
        <li
          v-for="endpoint in state.page.endpoints"
          :key="`${endpoint.source}:${endpoint.flowId}:${endpoint.nodeId}`"
          class="grid gap-x-4 gap-y-2 py-3 md:grid-cols-[7.5rem_minmax(0,1fr)_minmax(0,14rem)] md:items-start"
        >
          <WebhookProtectionBadge :protection="endpoint.protection" />
          <div class="min-w-0 space-y-1">
            <div class="flex items-start gap-1">
              <code class="min-w-0 text-xs leading-6 break-all">{{ webhookUrl(endpoint) }}</code>
              <Button
                size="icon-sm"
                variant="ghost"
                class="size-6 shrink-0"
                :aria-label="`Copy URL for ${endpoint.nodeName || endpoint.flowName}`"
                title="Copy URL"
                @click="copy(endpoint)"
              >
                <Copy />
              </Button>
            </div>
            <p class="text-muted-foreground">
              {{ endpoint.methods.join(', ') }}
              <template v-if="endpoint.requestsPerMinute">
                · up to {{ endpoint.requestsPerMinute }} requests per minute
              </template>
            </p>
            <details
              v-if="endpoint.allowedIps.length > 5"
              class="text-muted-foreground"
            >
              <summary class="cursor-pointer">
                Allowed IPs: {{ endpoint.allowedIps.length }} addresses and ranges
              </summary>
              <ul class="mt-1 space-y-1">
                <li
                  v-for="ip in endpoint.allowedIps"
                  :key="ip"
                >
                  <code class="text-xs break-all">{{ ip }}</code>
                </li>
              </ul>
            </details>
            <p
              v-else
              class="text-muted-foreground"
            >
              Allowed IPs: <template v-if="!endpoint.allowedIps.length">
                all
              </template>
              <template
                v-for="(ip, index) in endpoint.allowedIps"
                :key="ip"
              >
                {{ index ? ', ' : '' }}<code class="text-xs break-all">{{ ip }}</code>
              </template>
            </p>
          </div>
          <div class="min-w-0 space-y-1">
            <RouterLink
              :to="flowLink(endpoint)"
              class="block font-medium break-words text-primary-text hover:underline"
            >
              {{ endpoint.flowName }}
            </RouterLink>
            <p class="text-muted-foreground">
              {{ webhookAuthentication(endpoint) }}
              <template v-if="endpoint.source === WebhookSource.LEGACY">
                · legacy URL
              </template>
              <template v-if="endpoint.credentialId">
                · <RouterLink
                  :to="{ name: 'credentials', query: { credential: endpoint.credentialId } }"
                  class="break-words text-primary-text hover:underline"
                >
                  {{ endpoint.credentialName }}
                </RouterLink>
              </template>
            </p>
          </div>
        </li>
      </ul>
      <nav
        v-if="after || state.page.nextCursor"
        aria-label="Webhook pages"
        class="flex justify-end gap-2"
      >
        <Button
          variant="outline"
          :disabled="!after"
          @click="change({})"
        >
          First page
        </Button>
        <Button
          variant="outline"
          :disabled="!state.page.nextCursor"
          @click="router.push({ query: { ...route.query, after: state.page.nextCursor } })"
        >
          Next <ChevronRight />
        </Button>
      </nav>
    </template>
    <p class="text-sm text-muted-foreground">
      API tokens that can start runs also reach every active flow at <code class="text-xs">/hooks/&lt;flow ID&gt;</code>.
      Plugin callbacks, test URLs and MCP workflow endpoints are not listed.
    </p>
  </FlowOverview>
</template>
