<script setup lang="ts">
import { CircleAlert, Copy, Ellipsis, Pin } from '@lucide/vue'
import { create } from '@bufbuild/protobuf'
import { DropdownMenuContent, DropdownMenuItem, DropdownMenuPortal, DropdownMenuRoot, DropdownMenuTrigger } from 'reka-ui'
import { computed, inject, onUnmounted, ref, watch } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, runClient } from '@/api/client'
import { notifyError } from '@/lib/errorNotifications'
import DataTypeBadge from '@/components/DataTypeBadge.vue'
import ItemPager from '@/components/ItemPager.vue'
import JsonView from '@/components/JsonView.vue'
import SegmentedControl from '@/components/SegmentedControl.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { DataSide, type DataSource, GetNodeDataResponseSchema } from '@/gen/wormation/v1/run_pb'
import { pinActions, type LocalSource } from './pins'

import RunJsonView from './RunJsonView.vue'
import { MAIN } from './schema'
import { dataFields, dragDataField, expressionNodes, type DataField, type InputPage, type InsertMapping } from './dataMapping'

/**
 * Shows one page of a node's input or output. Nothing is loaded until the
 * panel is visible, and only the current page is kept in memory.
 */
const props = defineProps<{
  runId?: string
  localSources?: LocalSource[]
  nodeId: string
  side: 'input' | 'output'
  /** Changes when the node's status changes, to refresh the page. */
  version: string
  isTrigger?: boolean
  mappingOnly?: boolean
  canPin?: boolean
  insertField?: InsertMapping
}>()
const emit = defineEmits<{ sample: [page?: InputPage] }>()
const actions = inject(pinActions, undefined)
const highlighted = defineModel<number>('highlighted')
const upstreamNodes = inject(expressionNodes)

const PAGE = 20
const sources = ref<DataSource[]>([])
const selectedKey = ref('')
const offset = ref(0)
const total = ref(0)
const items = ref<unknown[]>([])
const status = ref('')
const nodeDisabled = ref(false)
const loadError = ref('')
const loading = ref(false)
const dataDiscarded = ref(false)
const view = ref<'table' | 'json' | 'schema'>(props.mappingOnly ? 'schema' : 'table')
const tableView = { label: 'Table', value: 'table' }
const jsonView = { label: 'JSON', value: 'json' }
const fieldsView = { label: 'Fields', value: 'schema' }
const viewOptions = computed(() => props.mappingOnly
  ? [fieldsView, jsonView, tableView]
  : [tableView, jsonView, fieldsView])
const showValues = ref(false)
const search = ref('')
const pinning = ref(false)
let activeRequest: AbortController | undefined

onUnmounted(() => activeRequest?.abort())

const key = (s: DataSource) => JSON.stringify([s.nodeId, s.port, s.toPort])
const sourceLabel = (s: DataSource) => {
  if (props.side === 'input' && props.isTrigger) {
    if (s.port === 'event') return 'Original event ($run.input)'
    return `Trigger input (${s.itemCount} ${s.itemCount === 1n ? 'item' : 'items'})`
  }
  const name = upstreamNodes?.value.find(({ value }) => value === s.nodeId)?.label
  const source = name && name !== s.nodeId ? `${name} (${s.nodeId})` : s.nodeId
  const parts = props.side === 'input' ? [source, s.port !== MAIN ? s.port : ''] : [s.port]
  const target = props.side === 'input' && s.toPort !== MAIN ? ` → ${s.toPort}` : ''
  if (props.localSources) {
    const pinned = props.localSources.find(item => item.nodeId === s.nodeId && item.port === s.port)
    if (props.side === 'output') return `${s.port} (${s.itemCount} items)`
    return `Pinned · ${source} / ${s.port}${target} · ${s.itemCount} items${pinned?.items ? '' : ' (omitted)'}`
  }
  return `${parts.filter(Boolean).join(' · ')}${target} (${s.itemCount} items)`
}

function localPage(inputs: LocalSource[]) {
  const index = sources.value.findIndex(s => key(s) === selectedKey.value)
  const first = index >= 0 ? index : Math.max(0, inputs.findIndex(s => s.items?.length))
  const options = inputs.map(({ nodeId, port, toPort, items }) => ({ nodeId, port, toPort, itemCount: BigInt(items?.length ?? 0) }))
  const items = inputs[first]?.items ?? []
  return create(GetNodeDataResponseSchema, {
    sources: options, selected: options[first], total: BigInt(items.length), status: 'pinned',
    itemsJson: JSON.stringify(items.slice(offset.value, offset.value + PAGE)),
  })
}

async function load() {
  activeRequest?.abort()
  const request = new AbortController()
  activeRequest = request
  loading.value = true
  loadError.value = ''
  if (props.mappingOnly) emit('sample')
  try {
    const selected = sources.value.find(s => key(s) === selectedKey.value)
    const res = props.localSources ? localPage(props.localSources) : await runClient.getNodeData({
      runId: props.runId,
      nodeId: props.nodeId,
      side: props.side === 'input' ? DataSide.INPUT : DataSide.OUTPUT,
      sourceNodeId: selected?.nodeId,
      sourcePort: selected?.port,
      offset: BigInt(offset.value),
      limit: PAGE,
    }, { signal: request.signal })
    if (request.signal.aborted) return
    const page: unknown = JSON.parse(res.itemsJson || '[]')
    if (!Array.isArray(page)) throw new Error('Invalid item data')
    sources.value = res.sources
    selectedKey.value = res.selected ? key(res.selected) : ''
    total.value = Number(res.total)
    items.value = page
    status.value = res.status
    nodeDisabled.value = res.nodeDisabled
    dataDiscarded.value = res.dataDiscarded
    if (props.mappingOnly && res.selected && !res.dataDiscarded && page.length) {
      emit('sample', {
        runId: props.runId, nodeId: props.nodeId, sourceNodeId: res.selected.nodeId,
        sourcePort: res.selected.port, offset: offset.value, label: sourceLabel(res.selected), items: page,
      })
    }
  } catch (err) {
    if (!request.signal.aborted) loadError.value = errorMessage(err)
  } finally {
    if (!request.signal.aborted) loading.value = false
  }
}

watch(
  [() => props.runId, () => props.nodeId, () => props.side, () => props.localSources],
  () => {
    // A different recording can reuse this panel while its first page loads.
    items.value = []
    sources.value = []
    total.value = 0
    status.value = ''
    dataDiscarded.value = false
    search.value = ''
    showValues.value = false
    selectedKey.value = ''
    offset.value = Math.floor((highlighted.value ?? 0) / PAGE) * PAGE
    void load()
  },
  { immediate: true },
)
watch(() => props.version, () => void load())

const sourceOptions = computed(() => sources.value.map((s) => ({ value: key(s), label: sourceLabel(s) })))
const forwarded = computed(() => nodeDisabled.value && sources.value.some((source) => source.itemCount > 0n))
const mappingReady = computed(() => !loading.value && !loadError.value && !dataDiscarded.value)

function selectSource(k: string | undefined) {
  if (!k) return
  selectedKey.value = k
  offset.value = 0
  void load()
}

function page(first: number) {
  offset.value = first
  void load()
}

function setView(value: string) {
  if (value === 'table' || value === 'json' || value === 'schema') view.value = value
}

const visibleItems = computed(() => {
  const query = search.value.toLowerCase().trim()
  return items.value.map((item, index) => ({ item, index }))
    .filter(({ item }) => !query || JSON.stringify(item).toLowerCase().includes(query))
})
const pageJson = computed(() => JSON.stringify(visibleItems.value.map(({ item }) => item), null, 2))
const previewVisible = computed(() => props.mappingOnly && showValues.value && mappingReady.value)
const fields = computed(() => dataFields(visibleItems.value.map(({ item }) => item), previewVisible.value))

async function copy(text: string) {
  try {
    await navigator.clipboard.writeText(text)
    toast.success('Copied')
  } catch {
    notifyError('Could not copy to clipboard', { message: 'Check whether this browser allows clipboard access.' })
  }
}

function mapField(field: DataField) {
  const expression = `{{ ${field.path} }}`
  if (!props.insertField?.(expression, field.arrayPath)) void copy(expression)
}

const selectedSource = computed(() => sources.value.find(entry => key(entry) === selectedKey.value))
const pinTarget = computed(() => props.canPin && (props.side === 'output' ? props.nodeId : selectedSource.value?.nodeId))
const ports = computed(() => pinTarget.value ? actions?.ports(pinTarget.value) ?? [] : [])
const pinned = computed(() => !!pinTarget.value && !!actions?.pinned(pinTarget.value))
const canCapture = computed(() => !!props.runId && !props.localSources && mappingReady.value
  && (status.value === 'succeeded' || forwarded.value || props.side === 'input'))
const otherPorts = computed(() => ports.value.filter(port => port !== selectedSource.value?.port))
async function pin(port?: string) {
  if (!pinTarget.value || !props.runId || !actions || pinning.value) return
  pinning.value = true
  try {
    await actions.capture(pinTarget.value, props.runId, port)
  } finally {
    pinning.value = false
  }
}
function togglePin() {
  if (pinned.value && pinTarget.value) actions?.unpin(pinTarget.value)
  else void pin()
}

function isRecord(item: unknown): item is Record<string, unknown> {
  return item !== null && typeof item === 'object' && !Array.isArray(item)
}

const columns = computed(() => {
  const cols = new Set<string>()
  for (const item of items.value) {
    if (isRecord(item)) Object.keys(item).forEach((k) => cols.add(k))
  }
  return [...cols].slice(0, 30)
})

const tableRows = computed(() => visibleItems.value.map(({ item, index }) => ({
  index,
  cells: columns.value.map((column) => {
    const value = isRecord(item) && Object.hasOwn(item, column) ? item[column] : undefined
    const structured = value !== null && typeof value === 'object'
    const text = structured ? JSON.stringify(value) : value === undefined ? '' : String(value)
    return { column, text: structured && text.length > 120 ? `${text.slice(0, 117)}…` : text, structured }
  }),
})))
</script>

<template>
  <div class="data">
    <Alert
      v-if="loadError"
      variant="destructive"
    >
      <CircleAlert />
      <AlertDescription>{{ loadError }}</AlertDescription>
    </Alert>
    <p
      v-if="mappingOnly && loading"
      class="muted"
      role="status"
    >
      Loading input fields…
    </p>

    <p
      v-if="side === 'input' && isTrigger && !loading && !loadError && !dataDiscarded && !sources.length"
      class="muted"
    >
      No input was recorded for this trigger.
    </p>
    <p
      v-else-if="!mappingOnly && !status && !loading"
      class="muted"
    >
      This node has not run (yet).
    </p>
    <p
      v-else-if="status === 'skipped'"
      class="muted"
    >
      {{ forwarded ? 'Disabled: items passed through unchanged.' : nodeDisabled ? 'Disabled: no items reached this node.' : 'Skipped: no items reached this node.' }}
    </p>

    <p
      v-if="dataDiscarded"
      class="muted"
    >
      Node data was discarded by the execution’s storage policy.
    </p>

    <div
      v-if="sources.length && !dataDiscarded"
      class="bar"
    >
      <div
        v-if="sources.length > 1"
        class="flex-1"
        :class="mappingOnly ? 'min-w-0' : 'min-w-48'"
      >
        <SimpleSelect
          :model-value="selectedKey"
          :options="sourceOptions"
          :aria-label="side === 'input' ? 'Input source' : 'Output port'"
          @update:model-value="selectSource"
        />
      </div>
      <span
        v-else
        class="muted"
      >{{ sourceLabel(sources[0]) }}</span>
      <Button
        v-if="mappingOnly && view === 'schema' && (fields.length || showValues)"
        type="button"
        size="sm"
        variant="outline"
        class="ml-auto"
        @click="showValues = !showValues"
      >
        {{ showValues ? 'Hide values' : 'Show values' }}
      </Button>
      <SegmentedControl
        v-if="!mappingOnly || items.length"
        :aria-label="mappingOnly ? 'Input data view' : 'Run data view'"
        :model-value="view"
        :options="viewOptions"
        @update:model-value="setView"
      />
    </div>

    <div
      v-if="ports.length && side === 'output' && (pinned || canCapture)"
      class="flex flex-wrap items-center gap-1"
    >
      <Button
        size="sm"
        :variant="pinned ? 'secondary' : 'outline'"
        :aria-pressed="pinned"
        data-pin-toggle
        :disabled="pinning"
        :title="pinned ? 'Unpin this node' : 'Use this output in manual runs instead of running the node'"
        @click="togglePin"
      >
        <Pin /> {{ pinned ? 'Pinned' : 'Pin output' }}
      </Button>
      <Button
        v-if="pinned && canCapture"
        size="sm"
        variant="outline"
        :disabled="pinning"
        @click="pin()"
      >
        Replace pin with this output
      </Button>
      <DropdownMenuRoot :modal="false">
        <DropdownMenuTrigger as-child>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label="More pin actions"
            title="More pin actions"
          >
            <Ellipsis />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuPortal>
          <DropdownMenuContent
            align="end"
            :side-offset="4"
            :collision-padding="8"
            class="z-50 max-w-72 rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md"
          >
            <DropdownMenuItem
              v-if="canCapture && otherPorts.length && selectedSource"
              class="cursor-default rounded-sm px-2 py-1.5 outline-none data-highlighted:bg-accent"
              @select="pin(selectedSource.port)"
            >
              Pin only {{ selectedSource.port }}
              <span class="block text-xs text-muted-foreground">
                {{ pinned ? 'Keeps the pinned data of the other ports.' : `${otherPorts.join(', ')} will return no items.` }}
              </span>
            </DropdownMenuItem>
            <DropdownMenuItem
              class="cursor-default rounded-sm px-2 py-1.5 outline-none data-highlighted:bg-accent"
              @select="actions?.edit(nodeId)"
            >
              Edit pinned data
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenuPortal>
      </DropdownMenuRoot>
    </div>
    <div
      v-else-if="ports.length && side === 'input' && canCapture && selectedSource"
      class="flex flex-wrap items-center gap-1"
    >
      <Button
        size="sm"
        variant="outline"
        :disabled="pinning || !items.length"
        @click="pin(selectedSource.port)"
      >
        <Pin /> Pin source output · {{ selectedSource.nodeId }} / {{ selectedSource.port }}
      </Button>
      <span
        v-if="ports.length > 1"
        class="muted"
      >Other ports without a pin return no items.</span>
    </div>
    <p
      v-if="previewVisible && fields.length"
      class="text-xs text-muted-foreground"
    >
      Each field shows its first available value on this page. Samples may come from different items.
    </p>
    <p
      v-if="mappingOnly && mappingReady && view === 'schema' && items.length && !fields.length"
      class="muted"
    >
      No input fields on this page.
    </p>
    <p
      v-if="mappingOnly && mappingReady && sources.length && !items.length"
      class="muted"
    >
      No items on this input branch.
    </p>
    <template v-if="items.length && (!mappingOnly || mappingReady)">
      <div
        v-if="!mappingOnly"
        class="flex items-center gap-1"
      >
        <Input
          v-model="search"
          placeholder="Search this page"
          aria-label="Search data"
          class="h-8"
        />
        <Button
          size="icon-sm"
          variant="ghost"
          aria-label="Copy current page"
          @click="copy(pageJson)"
        >
          <Copy />
        </Button>
      </div>
      <ul
        v-if="view === 'schema' && (!mappingOnly || fields.length)"
        class="rounded-md border p-1"
        :class="{ 'max-h-60 overflow-auto': !mappingOnly }"
      >
        <li
          v-for="field in fields"
          :key="field.path"
        >
          <button
            type="button"
            :draggable="!mappingOnly || mappingReady"
            :disabled="mappingOnly && !mappingReady"
            class="block w-full cursor-grab rounded-sm py-1 pr-1 text-left font-mono text-xs hover:bg-muted disabled:cursor-default disabled:opacity-50"
            :style="{ paddingLeft: `${field.depth + 0.25}rem` }"
            :title="`Insert, drag or copy ${field.path}`"
            @dragstart="dragDataField($event, field)"
            @click="mapField(field)"
          >
            <span class="flex items-center justify-between gap-2">
              <span class="truncate">{{ field.label }}</span>
              <DataTypeBadge
                :type="field.type"
                class="font-sans"
              />
            </span>
            <span
              v-if="field.preview !== undefined"
              class="mt-0.5 block wrap-anywhere whitespace-pre-wrap text-muted-foreground"
            >{{ field.preview }}</span>
          </button>
        </li>
      </ul>
      <div
        v-else-if="view === 'table' && columns.length"
        class="table-wrap"
      >
        <table>
          <thead>
            <tr>
              <th>#</th>
              <th
                v-for="col in columns"
                :key="col"
              >
                {{ col }}
              </th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="{ cells, index } in tableRows"
              :key="index"
              :class="{ 'bg-primary/10': highlighted === offset + index }"
            >
              <td class="muted">
                <button
                  type="button"
                  :aria-pressed="highlighted === offset + index"
                  @click="highlighted = offset + index"
                >
                  {{ offset + index + 1 }}
                </button>
              </td>
              <td
                v-for="{ column, text, structured } in cells"
                :key="column"
              >
                <button
                  type="button"
                  class="text-left hover:underline"
                  :title="`Copy ${column}`"
                  @click="copy(text)"
                >
                  <JsonView
                    v-if="structured"
                    :text="text"
                    inline
                  />
                  <template v-else>
                    {{ text }}
                  </template>
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <RunJsonView
        v-else
        :text="pageJson"
      />
      <ItemPager
        v-if="total > PAGE"
        :first="offset"
        :rows="PAGE"
        :total="total"
        @update:first="page"
      />
    </template>
    <p
      v-else-if="!mappingOnly && sources.length && !loading && !dataDiscarded && (status !== 'skipped' || forwarded)"
      class="muted"
    >
      No items.
    </p>
  </div>
</template>

<style scoped>
.data {
  display: flex;
  flex-direction: column;
  gap: 0.6rem;
  min-width: 0;
}
.bar {
  display: flex;
  gap: 0.5rem;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
}
.muted {
  margin: 0;
  font-size: 0.85rem;
  color: var(--muted-foreground);
}
.table-wrap {
  overflow: auto;
  max-height: 55vh;
  border: 1px solid var(--border);
  border-radius: 6px;
}
table {
  border-collapse: collapse;
  font-size: 0.8rem;
  width: max-content;
  min-width: 100%;
}
th,
td {
  padding: 0.3rem 0.5rem;
  border-bottom: 1px solid var(--border);
  text-align: left;
  vertical-align: top;
  max-width: 22rem;
  overflow-wrap: anywhere;
}
th {
  position: sticky;
  top: 0;
  background: var(--card);
}
</style>
