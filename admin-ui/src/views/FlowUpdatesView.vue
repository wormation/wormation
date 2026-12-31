<script setup lang="ts">
import { ArrowRight, ChevronRight, RefreshCw } from '@lucide/vue'
import { refDebounced } from '@vueuse/core'
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { errorMessage, flowClient } from '@/api/client'
import BuiltInUpgradeAssistant from '@/components/BuiltInUpgradeAssistant.vue'
import SegmentedControl from '@/components/SegmentedControl.vue'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import FlowOverview from '@/flow/FlowOverview.vue'
import {
  NodeUpdateSource, NodeUpdateState, type FlowNodeUpdates, type ListNodeUpdatesResponse, type NodeUpdate,
} from '@/gen/wormation/v1/flow_pb'
import { notifyError } from '@/lib/errorNotifications'
import { useAuthStore } from '@/stores/auth'

const states = [
  { value: 'all', label: 'All', state: NodeUpdateState.UNSPECIFIED },
  { value: 'available', label: 'Update available', state: NodeUpdateState.UPDATE_AVAILABLE },
  { value: 'publish', label: 'Publish to apply', state: NodeUpdateState.PUBLISH_TO_APPLY },
]
const sources = [
  { value: 'all', label: 'All nodes', source: NodeUpdateSource.UNSPECIFIED },
  { value: 'built-in', label: 'Built-in', source: NodeUpdateSource.BUILT_IN },
  { value: 'plugin', label: 'Plugin', source: NodeUpdateSource.PLUGIN },
]

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const tenant = computed(() => auth.user?.tenantId)
// The previous result stays visible while a new one loads.
const page = shallowRef<ListNodeUpdatesResponse>()
const loading = ref(false)
const failure = ref('')
const revision = ref(0)
const upgrading = ref(false)
// Nodes beyond the first 100 of a flow, loaded on demand.
const more = shallowRef<Record<string, NodeUpdate[]>>({})
const loadingMore = ref('')

function queryText(name: string) {
  const value = route.query[name]
  return typeof value === 'string' ? value : ''
}
const search = computed(() => queryText('q'))
const offset = computed(() => Math.max(0, Math.trunc(Number(queryText('offset'))) || 0))
const state = computed({
  get: () => states.find(({ value }) => value === queryText('state'))?.value ?? 'all',
  set: (value) => { void change({ state: value === 'all' ? undefined : value }) },
})
const source = computed({
  get: () => sources.find(({ value }) => value === queryText('source'))?.value ?? 'all',
  set: (value) => { void change({ source: value === 'all' ? undefined : value }) },
})
const filtered = computed(() => !!search.value || state.value !== 'all' || source.value !== 'all')
const request = computed(() => ({
  search: search.value,
  state: states.find(({ value }) => value === state.value)?.state,
  source: sources.find(({ value }) => value === source.value)?.source,
}))

// Any other filter starts again at the first page.
function change(query: Record<string, string | undefined>) {
  return router.replace({ query: { ...route.query, offset: undefined, ...query } })
}

const text = ref(search.value)
const typed = refDebounced(text, 250)
watch(typed, (value) => {
  const next = value.trim()
  if (route.name === 'flow-updates' && next !== search.value) void change({ q: next || undefined })
})
watch(search, (value) => {
  if (value !== text.value.trim()) text.value = value
})

let current = new AbortController()
watch(tenant, () => { page.value = undefined; upgrading.value = false })
watch([tenant, search, state, source, offset, revision], async (_, __, onCleanup) => {
  const controller = current = new AbortController()
  onCleanup(() => controller.abort())
  loading.value = true
  failure.value = ''
  loadingMore.value = ''
  try {
    const result = await flowClient.listNodeUpdates({ ...request.value, offset: offset.value }, { signal: controller.signal })
    if (controller.signal.aborted) return
    more.value = {}
    page.value = result
  } catch (error) {
    if (!controller.signal.aborted) failure.value = errorMessage(error)
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}, { immediate: true })

function nodesOf(flow: FlowNodeUpdates) {
  return [...flow.nodes, ...more.value[flow.id] ?? []]
}
async function loadMore(flow: FlowNodeUpdates) {
  const { signal } = current
  loadingMore.value = flow.id
  try {
    const { flows } = await flowClient.listNodeUpdates({
      ...request.value, flowId: flow.id, nodeOffset: nodesOf(flow).length,
    }, { signal })
    if (signal.aborted) return
    const nodes = flows[0]?.nodes ?? []
    if (nodes.length) more.value = { ...more.value, [flow.id]: [...more.value[flow.id] ?? [], ...nodes] }
    else revision.value++
  } catch (error) {
    if (!signal.aborted) notifyError('Could not load more nodes', { error })
  } finally {
    if (!signal.aborted) loadingMore.value = ''
  }
}

const available = (node: NodeUpdate) => node.state === NodeUpdateState.UPDATE_AVAILABLE
function version(node: NodeUpdate, value: string) {
  return node.source === NodeUpdateSource.PLUGIN ? value : `v${value}`
}
function nodeLink(flow: FlowNodeUpdates, node: NodeUpdate) {
  // A node that only the published version contains cannot be opened in the draft.
  return { name: 'flow', params: { id: flow.id }, query: available(node) ? { focusNode: node.id } : {} }
}
function action(node: NodeUpdate) {
  return available(node) && auth.editor ? 'Review update' : 'Open flow'
}
</script>

<template>
  <FlowOverview :updates="page?.updateAvailable">
    <div class="flex flex-wrap items-start justify-between gap-4">
      <p class="max-w-prose text-sm text-muted-foreground">
        Nodes in your flows that have a newer version. An update changes only the draft until you publish the flow.
      </p>
      <div class="flex flex-wrap gap-2">
        <Button
          v-if="auth.editor && state !== 'publish' && source !== 'plugin'"
          :disabled="loading || !page?.updateAvailable"
          @click="upgrading = true"
        >
          Built-in upgrade assistant
        </Button>
        <Button
          variant="outline"
          :disabled="loading"
          @click="revision++"
        >
          <RefreshCw :class="{ 'animate-spin': loading }" /> Refresh
        </Button>
      </div>
    </div>
    <BuiltInUpgradeAssistant
      v-if="upgrading && auth.editor"
      :search="search"
      @close="upgrading = false"
      @refresh="revision++"
    />

    <div class="flex flex-wrap items-center gap-3">
      <Input
        v-model="text"
        type="search"
        class="w-full sm:w-72"
        maxlength="200"
        placeholder="Search flow or node…"
        aria-label="Search outdated nodes by flow or node"
      />
      <SegmentedControl
        v-model="state"
        class="max-w-full flex-wrap"
        :options="states"
        aria-label="Update state"
      />
      <SegmentedControl
        v-model="source"
        class="max-w-full flex-wrap"
        :options="sources"
        aria-label="Node source"
      />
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
      Checking nodes…
    </p>
    <template v-if="page">
      <p
        v-if="!page.flows.length"
        class="border-t py-5 text-sm text-muted-foreground"
      >
        {{ page.flowCount && (filtered || offset) ? 'No outdated nodes match these filters.' : 'All nodes use the latest available version.' }}
      </p>
      <div
        v-else
        class="space-y-6"
        :aria-busy="loading"
      >
        <section
          v-for="flow in page.flows"
          :key="flow.id"
          :aria-labelledby="`updates-${flow.id}`"
        >
          <div class="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 border-b pb-2">
            <h2
              :id="`updates-${flow.id}`"
              class="min-w-0 font-medium break-words"
            >
              <RouterLink
                :to="{ name: 'flow', params: { id: flow.id } }"
                class="text-primary-text hover:underline"
              >
                {{ flow.name }}
              </RouterLink>
            </h2>
            <span class="text-sm text-muted-foreground">
              {{ !flow.publishedVersion ? 'Not published' : flow.active ? 'Active' : 'Inactive' }} ·
              {{ flow.nodeCount === 1 ? '1 node' : `${flow.nodeCount} nodes` }}
            </span>
          </div>
          <ul
            :aria-label="`Outdated nodes in ${flow.name}`"
            class="divide-y text-sm"
          >
            <li
              v-for="node in nodesOf(flow)"
              :key="node.id"
              class="grid gap-x-4 gap-y-2 py-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,13rem)_9rem] sm:items-center"
            >
              <div class="min-w-0">
                <p class="font-medium break-words">
                  {{ node.name }}
                </p>
                <p class="break-words text-muted-foreground">
                  {{ node.typeName }}<template v-if="node.package">
                    · {{ node.package }} plugin
                  </template><template v-if="node.disabled">
                    · Disabled
                  </template>
                </p>
              </div>
              <div class="min-w-0 space-y-1">
                <p class="flex flex-wrap items-center gap-1 tabular-nums">
                  <span class="sr-only">Current version</span>
                  <span class="break-all">{{ version(node, node.currentVersion) }}</span>
                  <ArrowRight
                    class="size-3.5 shrink-0 text-muted-foreground"
                    aria-hidden="true"
                  />
                  <span class="sr-only">Available version</span>
                  <span class="font-medium break-all">{{ version(node, node.availableVersion) }}</span>
                </p>
                <Badge
                  v-if="!available(node)"
                  variant="outline"
                >
                  Publish to apply
                </Badge>
                <p
                  v-else
                  class="text-xs text-muted-foreground"
                >
                  {{ node.published ? 'Draft and published' : 'Draft only' }}
                </p>
              </div>
              <Button
                variant="outline"
                size="sm"
                class="justify-self-start sm:justify-self-end"
                as-child
              >
                <RouterLink
                  :to="nodeLink(flow, node)"
                  :aria-label="`${action(node)}: ${node.name} in ${flow.name}`"
                >
                  {{ action(node) }}
                </RouterLink>
              </Button>
            </li>
          </ul>
          <Button
            v-if="flow.nodeCount > nodesOf(flow).length"
            variant="outline"
            size="sm"
            :disabled="loadingMore === flow.id"
            @click="loadMore(flow)"
          >
            Show more nodes ({{ flow.nodeCount - nodesOf(flow).length }})
          </Button>
        </section>
      </div>
      <nav
        v-if="offset || page.nextOffset !== undefined"
        aria-label="Node updates pages"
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
