<script setup lang="ts">
import { ChevronRight, RefreshCw, ShieldAlert, ShieldCheck, ShieldX } from '@lucide/vue'
import { refDebounced } from '@vueuse/core'
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { errorMessage, flowClient } from '@/api/client'
import SegmentedControl from '@/components/SegmentedControl.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import FlowOverview from '@/flow/FlowOverview.vue'
import OverviewGroup from '@/flow/OverviewGroup.vue'
import OverviewVerdict from '@/flow/OverviewVerdict.vue'
import WebhookRow from '@/flow/WebhookRow.vue'
import { WebhookProtection, type ListWebhookEndpointsResponse } from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'

const filters = [
  { value: 'all', label: 'All', protection: WebhookProtection.UNSPECIFIED },
  { value: 'open', label: 'Open', protection: WebhookProtection.OPEN },
  { value: 'protected', label: 'Protected', protection: WebhookProtection.PROTECTED },
  { value: 'unavailable', label: 'Unavailable', protection: WebhookProtection.UNAVAILABLE },
]

// In the order of the server, which lists the most urgent state first.
const groups = [
  {
    protection: WebhookProtection.OPEN, title: 'Open', icon: ShieldAlert, tone: 'warning' as const,
    hint: 'Anyone who knows the URL can start the flow. Set a credential or allowed IP addresses in the trigger to protect it.',
  },
  {
    protection: WebhookProtection.UNAVAILABLE, title: 'Unavailable', icon: ShieldX, tone: 'danger' as const,
    hint: 'Every request is rejected until the problem is fixed.',
  },
  {
    protection: WebhookProtection.PROTECTED, title: 'Protected', icon: ShieldCheck, tone: 'success' as const,
    hint: 'Callers need a secret, a signature or an allowed IP address.',
  },
]

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const tenant = computed(() => auth.user?.tenantId)
// The previous result stays visible while a new one loads.
const page = shallowRef<ListWebhookEndpointsResponse>()
const loading = ref(false)
const failure = ref('')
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

watch(tenant, () => {
  page.value = undefined
  openCount.value = undefined
})
watch([tenant, search, filter, after, revision], async (_, __, onCleanup) => {
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  loading.value = true
  failure.value = ''
  try {
    const result = await flowClient.listWebhookEndpoints({
      search: search.value,
      protection: filters.find(({ value }) => value === filter.value)?.protection,
      cursor: after.value,
    }, { signal: controller.signal })
    if (controller.signal.aborted) return
    page.value = result
    openCount.value = result.openCount
  } catch (error) {
    if (controller.signal.aborted) return
    // An outdated list could hide an open webhook.
    page.value = undefined
    failure.value = errorMessage(error)
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}, { immediate: true })

const complete = computed(() => !after.value && !page.value?.nextCursor)
const sections = computed(() => groups
  .map(group => ({ ...group, endpoints: page.value?.endpoints.filter(({ protection }) => protection === group.protection) ?? [] }))
  .filter(({ endpoints }) => endpoints.length))
const verdict = computed(() => {
  const open = page.value?.openCount
  if (!open) return 'No webhook is open to everyone'
  return open === 1 ? '1 webhook is open to everyone' : `${open} webhooks are open to everyone`
})
</script>

<template>
  <FlowOverview :open-webhooks="openCount">
    <div class="flex flex-wrap items-start justify-between gap-4 pt-1">
      <OverviewVerdict
        v-if="page && (page.endpoints.length || page.openCount || filtered || after)"
        :icon="page.openCount ? ShieldAlert : ShieldCheck"
        :tone="page.openCount ? 'warning' : 'success'"
        :title="verdict"
      >
        These URLs start published, active flows in this tenant. A reverse proxy or firewall can restrict access further.
      </OverviewVerdict>
      <p
        v-else
        class="max-w-prose text-sm text-muted-foreground"
      >
        URLs that start published, active flows in this tenant.
      </p>
      <div class="flex flex-wrap gap-2">
        <Button
          v-if="page?.openCount && filter !== 'open'"
          @click="filter = 'open'"
        >
          Show open
        </Button>
        <Button
          variant="outline"
          :disabled="loading"
          @click="revision++"
        >
          <RefreshCw :class="{ 'motion-safe:animate-spin': loading }" /> Refresh
        </Button>
      </div>
    </div>

    <div class="flex flex-wrap items-center gap-3">
      <Input
        v-model="text"
        type="search"
        class="w-full sm:w-80"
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
      v-if="failure"
      role="alert"
      class="py-4 text-sm text-destructive"
    >
      {{ failure }}
    </p>
    <p
      v-else-if="!page"
      role="status"
      class="py-4 text-sm text-muted-foreground"
    >
      Loading webhooks…
    </p>
    <template v-else>
      <div
        class="space-y-8 pt-2 transition-opacity"
        :class="{ 'opacity-60': loading }"
        :aria-busy="loading"
      >
        <OverviewGroup
          v-for="section in sections"
          :key="section.protection"
          :icon="section.icon"
          :tone="section.tone"
          :title="section.title"
          :hint="section.hint"
          :count="complete ? section.endpoints.length : undefined"
        >
          <WebhookRow
            v-for="endpoint in section.endpoints"
            :key="`${endpoint.source}:${endpoint.flowId}:${endpoint.nodeId}`"
            :endpoint="endpoint"
          />
        </OverviewGroup>
        <p
          v-if="!sections.length"
          class="border-t py-5 text-sm text-muted-foreground"
        >
          {{ filtered || after ? 'No webhooks match these filters.'
            : 'No live webhooks. Add a Webhook trigger to a flow, publish the flow and switch on Active.' }}
        </p>
      </div>
      <nav
        v-if="after || page.nextCursor"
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
          :disabled="!page.nextCursor"
          @click="router.push({ query: { ...route.query, after: page.nextCursor } })"
        >
          Next <ChevronRight />
        </Button>
      </nav>
    </template>
    <p class="max-w-prose text-sm text-muted-foreground">
      API tokens that can start runs also reach every active flow at <code class="text-xs">/hooks/&lt;flow ID&gt;</code>.
      Plugin callbacks, test URLs and MCP workflow endpoints are not listed.
    </p>
  </FlowOverview>
</template>
