<script setup lang="ts">
import { ChevronRight, CircleCheck, Download, RefreshCw } from '@lucide/vue'
import { refDebounced } from '@vueuse/core'
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { errorMessage, flowClient, versionClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import FlowActivityBars from '@/flow/FlowActivityBars.vue'
import FlowHealthRow from '@/flow/FlowHealthRow.vue'
import FlowOverview from '@/flow/FlowOverview.vue'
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
  { value: 'attention', label: 'Needs attention', states: [FAILING, WARNING] },
  { value: 'healthy', label: 'Healthy', states: [HEALTHY] },
  { value: 'inactive', label: 'Inactive', states: [INACTIVE] },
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
const failed = computed(() => sum(page.value?.activity?.failed))
const succeeded = computed(() => sum(page.value?.activity?.succeeded))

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
    <div class="flex flex-wrap items-center justify-between gap-4">
      <p class="text-sm text-muted-foreground">
        Published flows and their production executions.
        <template v-if="checkedAt">
          Checked at {{ checkedAt.toLocaleTimeString() }}.
        </template>
      </p>
      <div class="flex flex-wrap gap-2">
        <Button
          variant="outline"
          :disabled="loading"
          @click="revision++"
        >
          <RefreshCw :class="{ 'animate-spin': loading }" />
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
      <div class="grid gap-3 lg:grid-cols-[minmax(0,1fr)_20rem]">
        <div
          role="group"
          aria-label="Filter by health"
          class="grid grid-cols-2 gap-3 sm:grid-cols-4"
        >
          <button
            v-for="option in filters"
            :key="option.value"
            type="button"
            :aria-pressed="filter.value === option.value"
            class="rounded-md border p-3 text-start hover:bg-muted/50 focus-visible:outline-2 focus-visible:outline-ring aria-pressed:border-primary aria-pressed:bg-muted/50"
            @click="change({ state: option.value === 'all' ? undefined : option.value })"
          >
            <span
              class="block text-2xl font-semibold"
              :class="{ 'text-destructive': option.value === 'attention' && page.failing }"
            >{{ counts[option.value] }}</span>
            <span class="text-sm text-muted-foreground">{{ option.label }}</span>
          </button>
        </div>
        <div class="flex flex-col justify-between gap-2 rounded-md border p-3 text-sm">
          <FlowActivityBars
            :activity="page.activity"
            class="h-9"
          />
          <p class="flex flex-wrap justify-between gap-x-3 text-xs text-muted-foreground tabular-nums">
            <span>Executions, last 24 h</span>
            <span class="flex gap-3">
              <span><span class="inline-block size-2 rounded-xs bg-muted-foreground/40" /> {{ succeeded }} succeeded</span>
              <span><span class="inline-block size-2 rounded-xs bg-destructive" /> {{ failed }} failed</span>
            </span>
          </p>
        </div>
      </div>

      <p
        v-if="counts.all && !attention"
        role="status"
        class="flex items-center gap-2 rounded-md border p-3 text-sm"
      >
        <CircleCheck
          class="size-4 shrink-0 text-success"
          aria-hidden="true"
        />
        No published flow needs attention.
      </p>

      <Input
        v-if="counts.all"
        v-model="text"
        type="search"
        class="w-full sm:w-72"
        maxlength="200"
        placeholder="Search flows…"
        aria-label="Search published flows"
      />

      <div
        class="space-y-6"
        :aria-busy="loading"
      >
        <section
          v-for="section in sections"
          :key="section.value"
          :aria-labelledby="`health-${section.value}`"
        >
          <h2
            :id="`health-${section.value}`"
            class="border-b pb-2 font-medium"
          >
            {{ section.label }}
          </h2>
          <ul class="divide-y">
            <FlowHealthRow
              v-for="flow in section.flows"
              :key="flow.id"
              :flow="flow"
            />
          </ul>
        </section>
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
