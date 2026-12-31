<script setup lang="ts">
import { ChevronRight, CircleCheck, CircleX, Download, PowerOff, RefreshCw, TriangleAlert } from '@lucide/vue'
import { refDebounced } from '@vueuse/core'
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { errorMessage, flowClient, versionClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import FlowActivityBars from '@/flow/FlowActivityBars.vue'
import FlowHealthRow from '@/flow/FlowHealthRow.vue'
import FlowOverview from '@/flow/FlowOverview.vue'
import OverviewGroup from '@/flow/OverviewGroup.vue'
import OverviewVerdict from '@/flow/OverviewVerdict.vue'
import { sum } from '@/flow/health'
import { FlowHealthState, type ListFlowHealthResponse } from '@/gen/wormation/v1/flow_pb'
import { downloadJson } from '@/lib/download'
import { notifyError } from '@/lib/errorNotifications'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const tenant = computed(() => auth.user?.tenantId)
// The previous result stays visible while a new one loads.
const page = shallowRef<ListFlowHealthResponse>()
const checkedAt = ref<Date>()
const loading = ref(false)
const failure = ref('')
const revision = ref(0)
const exporting = ref(false)

const { FAILING, WARNING, HEALTHY, INACTIVE } = FlowHealthState
const groups = [
  {
    value: 'attention', label: 'Needs attention', states: [FAILING, WARNING],
    icon: TriangleAlert, tone: 'warning' as const, hint: 'Failing flows come first. Open the linked place to fix the cause.',
  },
  {
    value: 'healthy', label: 'Healthy', states: [HEALTHY],
    icon: CircleCheck, tone: 'success' as const, hint: 'No problem found.',
  },
  {
    value: 'inactive', label: 'Inactive', states: [INACTIVE],
    icon: PowerOff, tone: 'neutral' as const, hint: 'Switched off. Their triggers do not start executions.',
  },
]
const filters = [{ value: 'all', label: 'All flows', states: [] as FlowHealthState[] }, ...groups]

function queryText(name: string) {
  const value = route.query[name]
  return typeof value === 'string' ? value : ''
}
const search = computed(() => queryText('q'))
const offset = computed(() => Math.max(0, Math.trunc(Number(queryText('offset'))) || 0))
const filter = computed(() => filters.find(({ value }) => value === queryText('state')) ?? filters[0])
const filtered = computed(() => !!search.value || filter.value.value !== 'all')

// Any other filter starts again at the first page.
function change(query: Record<string, string | undefined>) {
  return router.replace({ query: { ...route.query, offset: undefined, ...query } })
}

const text = ref(search.value)
const typed = refDebounced(text, 250)
watch(typed, (value) => {
  const next = value.trim()
  if (route.name === 'flow-health' && next !== search.value) void change({ q: next || undefined })
})
watch(search, (value) => {
  if (value !== text.value.trim()) text.value = value
})

watch(tenant, () => { page.value = undefined })
watch([tenant, search, () => filter.value.value, offset, revision], async (_, __, onCleanup) => {
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  loading.value = true
  failure.value = ''
  try {
    const result = await flowClient.listFlowHealth({
      search: search.value, states: filter.value.states, offset: offset.value,
    }, { signal: controller.signal })
    if (controller.signal.aborted) return
    page.value = result
    checkedAt.value = new Date()
  } catch (error) {
    if (!controller.signal.aborted) failure.value = errorMessage(error)
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}, { immediate: true })

const attention = computed(() => page.value ? page.value.failing + page.value.warning : 0)
const counts = computed<Record<string, number>>(() => {
  const { healthy = 0, inactive = 0 } = page.value ?? {}
  return { all: attention.value + healthy + inactive, attention: attention.value, healthy, inactive }
})
const sections = computed(() => groups
  .map(group => ({ ...group, flows: page.value?.flows.filter(({ state }) => group.states.includes(state)) ?? [] }))
  .filter(({ flows }) => flows.length))
const complete = computed(() => !offset.value && page.value?.nextOffset === undefined)
const failed = computed(() => sum(page.value?.activity?.failed))
const succeeded = computed(() => sum(page.value?.activity?.succeeded))
const verdict = computed(() => {
  if (!counts.value.all) return
  if (!attention.value) return { title: 'No published flow needs attention.', icon: CircleCheck, tone: 'success' as const }
  return {
    title: `${attention.value} of ${counts.value.all} published ${counts.value.all === 1 ? 'flow' : 'flows'} ${attention.value === 1 ? 'needs' : 'need'} attention`,
    ...page.value?.failing ? { icon: CircleX, tone: 'danger' as const } : { icon: TriangleAlert, tone: 'warning' as const },
  }
})
// The share of each state. Every state that occurs stays visible.
const shares = computed(() => page.value ? [
  { label: 'failing', count: page.value.failing, color: 'bg-destructive' },
  { label: 'with a warning', count: page.value.warning, color: 'bg-warning' },
  { label: 'healthy', count: page.value.healthy, color: 'bg-success' },
  { label: 'inactive', count: page.value.inactive, color: 'bg-muted-foreground/40' },
].filter(({ count }) => count) : [])
const breakdown = computed(() => shares.value.map(({ count, label }) => `${count} ${label}`).join(', '))
// Rounded down, so 100% always means that nothing failed.
const successRate = computed(() => {
  const total = failed.value + succeeded.value
  return total ? `${Math.floor(succeeded.value / total * 1000) / 10}%` : ''
})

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
  <FlowOverview :attention="page && attention">
    <div class="flex flex-wrap items-start justify-between gap-4 pt-1">
      <OverviewVerdict
        v-if="verdict"
        v-bind="verdict"
      >
        {{ breakdown }}.
        <template v-if="checkedAt">
          Checked at {{ checkedAt.toLocaleTimeString() }}.
        </template>
      </OverviewVerdict>
      <p
        v-else
        class="text-sm text-muted-foreground"
      >
        Published flows and their production executions.
      </p>
      <div class="flex flex-wrap gap-2">
        <Button
          variant="outline"
          :disabled="loading"
          @click="revision++"
        >
          <RefreshCw :class="{ 'motion-safe:animate-spin': loading }" />
          Refresh
        </Button>
        <Button
          v-if="auth.editor"
          variant="outline"
          :disabled="exporting"
          @click="exportPublishedFlows"
        >
          <Download />
          Export published flows
        </Button>
      </div>
    </div>

    <p
      v-if="failure"
      role="alert"
      class="py-2 text-sm text-destructive"
    >
      {{ failure }}
    </p>
    <p
      v-if="!page && loading"
      role="status"
      class="py-4 text-sm text-muted-foreground"
    >
      Checking published flows…
    </p>
    <template v-if="page">
      <div
        v-if="counts.all"
        class="grid gap-x-10 gap-y-6 lg:grid-cols-2"
      >
        <div class="flex min-w-0 flex-col justify-end gap-2">
          <div
            role="img"
            :aria-label="`Published flows: ${breakdown}`"
            class="flex h-3 gap-0.5 overflow-hidden rounded-sm"
          >
            <div
              v-for="share in shares"
              :key="share.label"
              class="min-w-2"
              :class="share.color"
              :style="{ flexGrow: share.count }"
              :title="`${share.count} ${share.label}`"
            />
          </div>
          <div
            role="group"
            aria-label="Filter by health"
            class="grid grid-cols-2 gap-1 sm:grid-cols-4"
          >
            <button
              v-for="option in filters"
              :key="option.value"
              type="button"
              :aria-pressed="filter.value === option.value"
              class="rounded-md px-3 py-2 text-start text-muted-foreground hover:bg-muted/60 focus-visible:outline-2 focus-visible:outline-ring aria-pressed:bg-muted aria-pressed:text-foreground"
              @click="change({ state: option.value === 'all' ? undefined : option.value })"
            >
              <span class="block text-xl font-semibold text-foreground tabular-nums">{{ counts[option.value] }}</span>
              <span class="text-sm">{{ option.label }}</span>
            </button>
          </div>
        </div>
        <div class="flex min-w-0 flex-col gap-2 text-sm">
          <p class="flex flex-wrap items-baseline justify-between gap-x-4">
            <span class="font-medium">{{ successRate ? `${successRate} of executions succeeded` : 'No executions' }} in the last 24 hours</span>
            <span class="flex gap-4 text-muted-foreground tabular-nums">
              <span><span class="inline-block size-2 rounded-xs bg-muted-foreground/40" /> {{ succeeded }} succeeded</span>
              <span><span class="inline-block size-2 rounded-xs bg-destructive" /> {{ failed }} failed</span>
            </span>
          </p>
          <FlowActivityBars
            :activity="page.activity"
            class="h-14"
          />
          <p
            class="flex justify-between text-xs text-muted-foreground"
            aria-hidden="true"
          >
            <span>24 h ago</span><span>12 h ago</span><span>Now</span>
          </p>
        </div>
      </div>

      <Input
        v-if="counts.all"
        v-model="text"
        type="search"
        class="w-full sm:w-80"
        maxlength="200"
        placeholder="Search flows…"
        aria-label="Search published flows"
      />

      <div
        class="space-y-8 pt-2 transition-opacity"
        :class="{ 'opacity-60': loading }"
        :aria-busy="loading"
      >
        <OverviewGroup
          v-for="section in sections"
          :key="section.value"
          :icon="section.icon"
          :tone="section.tone"
          :title="section.label"
          :hint="section.hint"
          :count="complete ? section.flows.length : undefined"
        >
          <FlowHealthRow
            v-for="flow in section.flows"
            :key="flow.id"
            :flow="flow"
          />
        </OverviewGroup>
        <p
          v-if="!sections.length"
          class="border-t py-5 text-sm text-muted-foreground"
        >
          {{ filtered || offset ? 'No published flows match these filters.' : 'No published flows. Publish a flow to check it here.' }}
        </p>
      </div>

      <nav
        v-if="offset || page.nextOffset !== undefined"
        aria-label="Published flows pages"
        class="flex justify-end gap-2"
      >
        <Button
          variant="outline"
          :disabled="!offset"
          @click="change({})"
        >
          First page
        </Button>
        <Button
          variant="outline"
          :disabled="page.nextOffset === undefined"
          @click="router.push({ query: { ...route.query, offset: String(page.nextOffset) } })"
        >
          Next <ChevronRight />
        </Button>
      </nav>
    </template>
  </FlowOverview>
</template>
