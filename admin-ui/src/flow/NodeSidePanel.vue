<script setup lang="ts">
import { Activity, Copy, Info, LogIn, LogOut, Maximize2, Minimize2, PinOff, Play, Settings, SkipForward, SlidersHorizontal, StepForward, Trash2, X } from '@lucide/vue'
import { useMediaQuery, useStorage } from '@vueuse/core'
import { computed, defineAsyncComponent, inject, nextTick, provide, ref, shallowRef, useId, useTemplateRef, watch } from 'vue'
import { toast } from 'vue-sonner'

import NodeIcon from '@/components/NodeIcon.vue'
import StatusBadge from '@/components/StatusBadge.vue'
import SegmentedControl from '@/components/SegmentedControl.vue'
import SimpleSelect, { type Option } from '@/components/SimpleSelect.vue'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import type { NodeDescription, NodeSettings, NodeType } from '@/gen/wormation/v1/flow_pb'
import { AssistantPurpose } from '@/gen/wormation/v1/assistant_pb'
import { mappingContext } from './fields/mapping'
import { fieldSegment } from './dataMapping'
import { notifyError } from '@/lib/errorNotifications'

import NodeConfigPanel from './NodeConfigPanel.vue'
import NodeDetailsLayout from './NodeDetailsLayout.vue'
import { stickyNote } from './stickyNote'
import NodeSettingsPanel from './NodeSettingsPanel.vue'
import PanelResizeHandle from './PanelResizeHandle.vue'
import RunDataPanel from './RunDataPanel.vue'
import type { DataView } from './nodeData'
import ExecutionError from './ExecutionError.vue'
import { codeErrorLine } from './fields/codeError'
import ChildRuns from './ChildRuns.vue'
import AgentTrace from './AgentTrace.vue'
import { duration, formatTime, totalItems } from './runview'
import { editorAssistant } from './assistant'
import { categoryStyle } from './nodeCategories'
import { cacheReason, lookupMode } from './cache'
import { type Config, ERROR, legacyDatabase, outputPorts, rowExistsFilters } from './schema'
import { expressionInputPage, expressionNodes, expressionRunFields, mappingTarget, type DataField, type InputPage, type InsertMapping } from './dataMapping'

const DescriptionPanel = defineAsyncComponent(() => import('./DescriptionPanel.vue'))
const props = defineProps<{
  nodeId: string
  warning?: string
  configError?: string
  nodeType?: NodeType
  compiling?: boolean
  latestVersion?: number
  pluginVersions?: { type: string; version: string }[]
  config: Config
  maxWidth: number
  settings?: NodeSettings
  runtimePorts?: string[]
  readonly?: boolean
  protectFromDelete?: boolean
  /** The run followed on the canvas. Input and output can come from other runs. */
  runId?: string
  inputs: DataView[]
  inputChoice?: DataView['value']
  outputs: DataView[]
  /** Searching recent executions for data. */
  looking?: boolean
  debugging?: boolean
  /** The debugged execution did not contain this node. */
  missing?: boolean
  canRunFrom?: boolean
  cacheBody?: boolean
  lookupBody?: boolean
  runError?: string
  name?: string
  description?: NodeDescription
  pinned?: boolean
  busy?: boolean
  testProblem?: { reason: string; fix?: 'unpin' | 'refresh' }
  testPackageFlow?: boolean
  inputSources: { id: string; label: string }[]
  inputCount?: number
  inputTriggers: Option[]
  inputTrigger?: string
  upstreamNodes: Option[]
  triggerFields: DataField[]
  workflowChatInput?: boolean
  sampleBlocksLoad?: boolean
  inputRun?: boolean
  runFinished?: boolean
  inputError?: string
  paused?: boolean
  /** Survives a changed node ID, so the panel keeps its state. */
  panelKey?: string
  /** Why the node ID cannot change right now. */
  idProblem?: string
}>()
const emit = defineEmits<{
  upgrade: [type?: string, samples?: unknown[]]
  'flush-note': []
  'update:description': [NodeDescription]
  'update:config': [Config]; 'update:settings': [NodeSettings]; 'update:name': [string]
  'use-inline-loop': []
  run: [action: 'input' | 'test']; unpin: []; 'run-from': []
  'update:input-choice': [choice: DataView['value']]
  'update:input-trigger': [id?: string]
  close: []; delete: []; 'change-id': []
}>()

const tab = ref('params')
watch(tab, () => emit('flush-note'))
const input = computed(() => props.inputs.find(({ value }) => value === props.inputChoice) ?? props.inputs[0])
// Every draft edit plans the pins again. Keep unchanged items so typing does not reload them.
const pinnedInput = computed<{ sources?: DataView['sources']; key?: string }>((previous) => {
  const sources = input.value?.sources
  const key = JSON.stringify(sources)
  return previous && previous.key === key ? previous : { sources, key }
})
const inputItems = computed(() => pinnedInput.value.sources)
const outputChoice = ref<DataView['value']>()
const output = computed(() => props.outputs.find(({ value }) => value === outputChoice.value) ?? props.outputs[0])
// Status, errors and traces describe a run, also while pinned items are shown.
const result = computed(() => output.value?.runId ? output.value : props.outputs.find(({ runId }) => runId))
const nodeState = computed(() => result.value?.state)
const resultRunId = computed(() => result.value?.runId ?? (props.runError ? props.runId : undefined))
const viewNames = { pinned: 'Pinned', latest: 'Latest', original: 'Original', recent: 'Recent' }
const choices = (views: DataView[]) => views.map(({ value }) => ({ value, label: viewNames[value] }))
function chooseInput(value: string) {
  const view = props.inputs.find((candidate) => candidate.value === value)
  if (view) emit('update:input-choice', view.value)
}
function chooseOutput(value: string) {
  outputChoice.value = props.outputs.find((candidate) => candidate.value === value)?.value
}
const parameters = useTemplateRef<InstanceType<typeof NodeConfigPanel>>('parameters')
async function validateForTest() {
  if (tab.value !== 'params' || !parameters.value) {
    const nodeId = props.nodeId
    tab.value = 'params'
    // Reka mounts the tab contents after Vue applies the tab change.
    await new Promise(resolve => requestAnimationFrame(resolve))
    if (props.nodeId !== nodeId || tab.value !== 'params') return false
  }
  return parameters.value?.validateForTest() ?? false
}
function focusToggle(event: PointerEvent) {
  if (event.currentTarget instanceof HTMLElement) event.currentTarget.focus()
}
const note = computed(() => props.nodeType?.type === 'core.note' ? stickyNote(props.config) : undefined)
const nodeTitle = computed(() => props.name || note.value?.type.title || props.nodeType?.displayName)
const errorPanel = useTemplateRef<InstanceType<typeof ExecutionError>>('errorPanel')
// The worker uses the retry fields for compilation waits, even before the node runs.
const compilationWait = computed(() => nodeState.value?.status === 'waiting'
  && /^Waiting for plugin .+ to compile:/.test(nodeState.value.error))
const retryingFailure = computed(() => !compilationWait.value && !!nodeState.value?.retryAt)
const nodeError = computed(() => !compilationWait.value && nodeState.value?.error.trim() ? nodeState.value.error : props.runError ?? '')
const errorTitle = computed(() => {
  if (retryingFailure.value) return 'Last attempt failed'
  if (nodeState.value?.status === 'failed') return 'Node failed'
  return 'Node error'
})
const errorDetails = computed(() => [
  { label: 'Run ID', value: resultRunId.value ?? '' },
  { label: 'Node', value: props.name?.trim() || props.nodeType?.displayName || props.nodeId },
].filter(({ value }) => value))

// Only attach diagnostics to the script or rules that were actually tested.
const tested = shallowRef<{ config: string; runId?: string }>()
const codeLine = ref<number>()
const testConfig = computed(() => {
  if (props.nodeType?.type === 'core.code') return JSON.stringify([props.config.mode, props.config.source])
  if (props.nodeType?.type === 'core.screenText') return JSON.stringify(props.config.rules)
  return undefined
})
function test() {
  tested.value = testConfig.value ? { config: testConfig.value } : undefined
  emit('run', 'test')
}
watch(() => props.runId, (runId) => {
  if (tested.value) tested.value = tested.value.runId ? undefined : { ...tested.value, runId }
})
const testError = computed(() => tested.value?.runId && tested.value.runId === resultRunId.value
  && tested.value.config === testConfig.value && !props.readonly ? nodeError.value : '')
const codeError = computed(() => props.nodeType?.type === 'core.code' ? testError.value : '')
const errorLine = computed(() => codeErrorLine(codeError.value))
async function goToErrorLine() {
  const line = errorLine.value
  tab.value = 'params'
  codeLine.value = undefined
  await nextTick()
  codeLine.value = line
}

async function copyId() {
  try {
    await navigator.clipboard.writeText(props.nodeId)
    toast.success('Node ID copied')
  } catch {
    notifyError('Could not copy the node ID', { message: 'Check whether this browser allows clipboard access.' })
  }
}

const outputJump = ref(0)
function openOutput(itemIndex?: number, latest = false) {
  if (itemIndex !== undefined) {
    highlighted.value = itemIndex
    outputJump.value++
  }
  if (latest || itemIndex !== undefined) chooseOutput('latest')
  tab.value = 'output'
}

function openInput() {
  tab.value = canMap.value ? 'params' : 'input'
  showMapping.value = true
}

function focusError() {
  errorPanel.value?.focus()
}

function openParameters() {
  tab.value = 'params'
}

const parametersActive = computed(() => tab.value === 'params')
async function openDescription() {
  tab.value = 'description'
  await nextTick()
  document.getElementById(editorId)?.querySelector<HTMLElement>('[role=tab][aria-selected=true]')?.focus()
}
defineExpose({ openOutput, openInput, openParameters, openDescription, parametersActive, focusError, validateForTest })

const assistant = inject(editorAssistant)
const MIN_EDITOR_WIDTH = 320
const narrowScreen = useMediaQuery('(width < 40rem)')
const compact = computed(() => narrowScreen.value || props.maxWidth < MIN_EDITOR_WIDTH)
const showMapping = ref<boolean>()
const inputPage = shallowRef<InputPage>()
const insertField = shallowRef<InsertMapping>()
provide(mappingTarget, (insert) => { insertField.value = insert })
provide(expressionInputPage, computed(() => {
  const page = inputPage.value
  return page?.runId === mappingRunId.value && paneVisible.value ? page : undefined
}))
provide(expressionNodes, computed(() => props.upstreamNodes))
const mapping = inject(mappingContext, undefined)
// The mapping context changes with every edit. Keep the same array while the fields
// are equal, because expression editors close their suggestions when it is replaced.
const resultFields = computed<DataField[]>((previous) => {
  const next = (mapping?.value.resultFields ?? []).map(({ path, type }) => ({
    label: path[path.length - 1], path: `$json${path.map(fieldSegment).join('')}`, type, depth: path.length - 1,
  }))
  return previous && JSON.stringify(previous) === JSON.stringify(next) ? previous : next
})
provide(expressionRunFields, computed(() => [...props.triggerFields, ...resultFields.value]))
const mappingPaneId = useId()
const mappingHeading = useTemplateRef<HTMLHeadingElement>('mappingHeading')
const editorId = useId()
const canMap = computed(() => !note.value && !props.readonly && !props.nodeType?.trigger && !!props.inputSources.length)
const paneVisible = computed(() => tab.value === 'params' && (showMapping.value ?? !compact.value) && canMap.value)
const mappingRunId = computed(() => paneVisible.value ? input.value?.runId : undefined)
watch([mappingRunId, inputItems], () => { inputPage.value = undefined })
const loadsInput = computed(() => !input.value || !!input.value.stale)

async function insertTriggerField(path: string) {
  const expression = `{{ ${path} }}`
  if (insertField.value?.(expression)) return
  try {
    await navigator.clipboard.writeText(expression)
    toast.success('Copied')
  } catch (error) {
    notifyError('Could not copy the trigger field', { error })
  }
}

const DEFAULT_EDITOR_WIDTH = 420
const MAX_EDITOR_WIDTH = 900
const DEFAULT_MAPPING_WIDTH = 280
const MIN_MAPPING_WIDTH = 240
const preferredEditorWidth = useStorage('rustmation.node-panel.width', DEFAULT_EDITOR_WIDTH)
const preferredMappingWidth = useStorage('rustmation.node-panel.input-width', DEFAULT_MAPPING_WIDTH)
const sideBySide = computed(() => paneVisible.value && props.maxWidth >= MIN_EDITOR_WIDTH + DEFAULT_MAPPING_WIDTH)
// Size the editor first so resizing Input cannot squeeze the Parameters pane.
const editorWidthLimit = computed(() => Math.min(MAX_EDITOR_WIDTH, props.maxWidth - (sideBySide.value ? MIN_MAPPING_WIDTH : 0)))
const minEditorWidth = computed(() => Math.min(MIN_EDITOR_WIDTH, editorWidthLimit.value))
const editorWidth = computed(() => {
  const preferred = Number.isFinite(preferredEditorWidth.value) ? preferredEditorWidth.value : DEFAULT_EDITOR_WIDTH
  return Math.round(Math.min(editorWidthLimit.value, Math.max(minEditorWidth.value, preferred)))
})
const maxMappingWidth = computed(() => props.maxWidth - editorWidth.value)
const mappingWidth = computed(() => {
  if (!sideBySide.value) return 0
  const preferred = Number.isFinite(preferredMappingWidth.value) ? preferredMappingWidth.value : DEFAULT_MAPPING_WIDTH
  return Math.round(Math.min(maxMappingWidth.value, Math.max(MIN_MAPPING_WIDTH, preferred)))
})
const sidebarWidth = computed(() => editorWidth.value + mappingWidth.value)
const maxEditorWidth = computed(() => sideBySide.value
  ? Math.min(MAX_EDITOR_WIDTH, sidebarWidth.value - MIN_MAPPING_WIDTH)
  : editorWidthLimit.value)

// The inner divider redistributes the visible width, even at the canvas limit.
// Without a side-by-side input pane this handle is the sidebar's outer edge.
function resizeEditor(width: number) {
  if (sideBySide.value) {
    width = Math.min(width, maxEditorWidth.value)
    preferredMappingWidth.value = sidebarWidth.value - width
  }
  preferredEditorWidth.value = width
}

// In the dialog the two panes share a fixed width. Zero restores the responsive default.
const preferredExpandedWidth = useStorage('rustmation.node-panel.expanded-input-width', 0)
function expandedInputWidth(dialogWidth: number) {
  const preferred = preferredExpandedWidth.value
  const width = Number.isFinite(preferred) && preferred > 0 ? preferred : Math.min(576, Math.round(dialogWidth * 0.32))
  return Math.max(MIN_MAPPING_WIDTH, Math.min(dialogWidth - MIN_EDITOR_WIDTH, width))
}

async function toggleMapping(event: MouseEvent) {
  showMapping.value = !paneVisible.value
  if (showMapping.value && event.detail === 0) {
    await nextTick()
    mappingHeading.value?.focus()
  }
}

const highlighted = ref<number>()
// Jump to the output once the node has run.
watch(
  () => props.runId,
  (id) => {
    if (id && !note.value && tab.value === 'params' && props.readonly) tab.value = 'output'
  },
  { immediate: true },
)
const version = computed(() => {
  const state = nodeState.value
  return `${output.value?.version}:${state?.status ?? ''}:${state?.finishedAt ?? ''}:${totalItems(state)}:${state?.usageJson ?? ''}`
})
const usage = computed(() => {
  if (!nodeState.value?.usageJson) return undefined
  try {
    const value: unknown = JSON.parse(nodeState.value.usageJson)
    if (
      typeof value === 'object' && value !== null
      && 'input_tokens' in value && typeof value.input_tokens === 'number'
      && 'output_tokens' in value && typeof value.output_tokens === 'number'
    ) {
      const cost = 'cost_micros' in value && typeof value.cost_micros === 'number'
        ? ` · $${(value.cost_micros / 1e6).toFixed(6)} estimated`
        : ''
      return `${value.input_tokens} input · ${value.output_tokens} output tokens${cost}`
    }
  } catch {
    return undefined
  }
  return undefined
})
</script>

<template>
  <NodeDetailsLayout
    :key="panelKey ?? nodeId"
    v-slot="{ expanded, dialogWidth, toggle }"
    :title="nodeTitle || nodeId"
    :width="sidebarWidth"
    :horizontal="!!mappingWidth"
    :compact="compact"
    @close="emit('close')"
  >
    <PanelResizeHandle
      v-if="mappingWidth && !expanded"
      side="left"
      aria-label="Resize input pane"
      :aria-controls="mappingPaneId"
      :width="mappingWidth"
      :min-width="MIN_MAPPING_WIDTH"
      :max-width="maxMappingWidth"
      @resize="preferredMappingWidth = $event"
      @reset="preferredMappingWidth = DEFAULT_MAPPING_WIDTH"
    />
    <section
      v-show="paneVisible"
      :id="mappingPaneId"
      :aria-labelledby="`${mappingPaneId}-title`"
      class="min-w-0 shrink-0 overflow-auto overscroll-contain border-l bg-card px-4 py-3"
      :class="expanded ? 'max-h-[33%] border-b sm:max-h-none sm:w-(--input-width) sm:border-b-0' : { 'max-h-[min(33%,15rem)] border-b': !mappingWidth }"
      :style="expanded ? { '--input-width': `${expandedInputWidth(dialogWidth)}px` } : { width: mappingWidth ? `${mappingWidth}px` : undefined }"
    >
      <h2
        :id="`${mappingPaneId}-title`"
        ref="mappingHeading"
        class="text-sm font-semibold"
        tabindex="-1"
      >
        Input
      </h2>
      <p class="mt-1 mb-3 text-xs text-muted-foreground">
        Select a field to insert it into the last focused parameter, or drag it to a parameter.
      </p>
      <div class="mb-3 space-y-2 border-b pb-3">
        <SimpleSelect
          v-if="inputTriggers.length > 1"
          :options="inputTriggers"
          :model-value="inputTrigger"
          aria-label="Trigger to load input from"
          @update:model-value="emit('update:input-trigger', $event)"
        />
        <div
          v-if="input"
          class="flex flex-wrap items-center gap-2 text-xs"
          role="group"
          aria-label="Input source"
        >
          <SegmentedControl
            v-if="inputs.length > 1"
            aria-label="Input version"
            :model-value="input.value"
            :options="choices(inputs)"
            @update:model-value="chooseInput"
          />
          <span class="font-medium">{{ input.label }}</span>
          <span
            v-if="input.stale"
            class="rounded-sm border border-warning/60 bg-warning/10 px-1.5 py-0.5"
            :title="input.stale"
          >Outdated</span>
        </div>
        <p
          v-if="input?.stale"
          class="text-xs text-muted-foreground"
        >
          {{ input.stale }} Refresh input to update this data.
        </p>
        <p
          v-else-if="!input"
          role="status"
          class="text-xs text-muted-foreground"
        >
          {{ looking ? 'Looking for recent data…' : missing ? 'Not in this execution.' : 'No input data yet.' }}
        </p>
        <p
          v-if="cacheBody"
          class="text-xs text-muted-foreground"
        >
          Load input and test the steps on the Cache frame.
        </p>
        <template v-else-if="input?.value !== 'pinned'">
          <Button
            size="sm"
            :variant="loadsInput ? 'default' : 'outline'"
            :disabled="busy || !inputTrigger || sampleBlocksLoad"
            @click="emit('run', 'input')"
          >
            <StepForward /> {{ inputRun && busy ? 'Loading input…' : input ? 'Refresh input' : 'Load input' }}
          </Button>
          <p class="text-xs text-muted-foreground">
            Runs upstream steps and stops before this node. Upstream steps can have side effects.
          </p>
        </template>
        <p
          v-if="!inputTriggers.length"
          class="text-xs text-muted-foreground"
        >
          Connect the upstream steps to a trigger.
        </p>
      </div>
      <slot
        name="trigger-input"
        :insert="insertTriggerField"
      />
      <details
        v-if="resultFields.length"
        open
        class="space-y-1 text-xs"
      >
        <summary>Result fields</summary>
        <button
          v-for="field in resultFields"
          :key="field.path"
          type="button"
          class="block break-all text-left hover:underline"
          @click="insertTriggerField(field.path)"
        >
          {{ field.path }} · {{ field.type }}
        </button>
      </details>
      <ul
        v-if="!input"
        class="space-y-1 text-xs text-muted-foreground"
      >
        <li
          v-for="source in inputSources"
          :key="source.id"
        >
          {{ source.label }}
        </li>
      </ul>
      <p
        v-if="inputRun && inputError"
        class="text-xs text-destructive"
        role="status"
      >
        Upstream run failed: {{ inputError }}
      </p>
      <RunDataPanel
        v-if="input && paneVisible"
        :key="input.runId"
        :run-id="input.runId"
        :local-sources="inputItems"
        :can-pin="!readonly && !!input.runId"
        :node-id="nodeId"
        side="input"
        :version="input.version"
        :insert-field="insertField"
        mapping-only
        @sample="inputPage = $event"
      />
    </section>
    <div
      v-if="expanded && paneVisible && dialogWidth >= MIN_MAPPING_WIDTH + MIN_EDITOR_WIDTH"
      class="relative z-20 hidden sm:block"
    >
      <PanelResizeHandle
        side="right"
        aria-label="Resize input pane"
        :aria-controls="mappingPaneId"
        :width="expandedInputWidth(dialogWidth)"
        :min-width="MIN_MAPPING_WIDTH"
        :max-width="dialogWidth - MIN_EDITOR_WIDTH"
        @resize="preferredExpandedWidth = $event"
        @reset="preferredExpandedWidth = 0"
      />
    </div>
    <PanelResizeHandle
      v-if="!expanded"
      side="left"
      aria-label="Resize node editor"
      :aria-controls="editorId"
      :width="editorWidth"
      :min-width="minEditorWidth"
      :max-width="maxEditorWidth"
      :style="{ marginLeft: `${mappingWidth}px` }"
      @resize="resizeEditor"
      @reset="resizeEditor(DEFAULT_EDITOR_WIDTH)"
    />
    <aside
      :id="editorId"
      class="flex min-h-0 min-w-0 flex-1 flex-col overflow-auto border-l bg-card"
    >
      <header
        class="flex items-center gap-2 px-4 pt-3 pb-1 wrap-anywhere max-sm:flex-wrap"
        :class="{ 'sticky top-0 z-10 shrink-0 border-b bg-card pb-3': expanded }"
      >
        <component
          :is="note.type.icon"
          v-if="note"
          class="size-5"
          :aria-label="note.type.label"
        />
        <NodeIcon
          v-else
          :name="nodeType?.icon"
          :glyph="nodeType?.customIcon"
          class="size-5"
          :style="{ color: nodeType ? categoryStyle(nodeType.category).accent : 'var(--primary)' }"
        />
        <div class="flex min-w-0 flex-1 flex-col">
          <strong
            class="max-sm:line-clamp-2"
            :title="nodeTitle"
          >{{ nodeTitle || 'Unknown node' }}</strong>
          <small class="text-xs text-muted-foreground">
            {{ nodeId }}
            <template v-if="nodeType?.behaviorVersion"> · Behavior v{{ nodeType.behaviorVersion }}{{ nodeType.deprecated ? ' (deprecated)' : '' }}</template>
          </small>
          <Button
            v-if="nodeType?.deprecated && latestVersion && latestVersion > (nodeType.behaviorVersion ?? 1) && !readonly"
            variant="link"
            size="sm"
            class="self-start px-0"
            :disabled="busy"
            @click="emit('upgrade', undefined, inputPage?.nodeId === nodeId ? inputPage.items.slice(0,10) : [])"
          >
            Preview upgrade to v{{ latestVersion }}
          </Button>
          <slot name="replacement" />
          <template v-if="!readonly">
            <Button
              v-for="target in pluginVersions"
              :key="target.type"
              variant="link"
              size="sm"
              class="self-start px-0"
              :disabled="busy"
              @click="emit('upgrade', target.type)"
            >
              Switch draft to {{ target.version }}
            </Button>
          </template>
        </div>
        <div
          v-if="!note && (nodeState || (input && !nodeType?.trigger))"
          class="flex items-center text-xs text-muted-foreground max-sm:order-last max-sm:basis-full max-sm:pl-7"
        >
          <StatusBadge
            v-if="nodeState"
            :status="nodeState.status === 'succeeded' && nodeState.errorCount ? 'succeeded_with_errors' : nodeState.status"
          />
          <template v-else>
            Not run
          </template>
        </div>
        <Button
          v-if="!readonly && !protectFromDelete"
          title="Delete node"
          variant="ghost"
          size="icon-sm"
          class="text-destructive"
          aria-label="Delete node"
          @click="emit('delete')"
        >
          <Trash2 />
        </Button>
        <Button
          v-if="!note"
          v-show="!compact"
          data-toggle-details
          variant="ghost"
          size="icon-sm"
          :aria-label="expanded ? 'Restore sidebar' : 'Expand node details'"
          :title="expanded ? 'Restore sidebar' : 'Expand node details'"
          @pointerdown="focusToggle"
          @click="toggle"
        >
          <Minimize2 v-if="expanded" />
          <Maximize2 v-else />
        </Button>
        <Button
          data-close-details
          variant="ghost"
          size="icon-sm"
          aria-label="Close"
          @click="emit('close')"
        >
          <X />
        </Button>
      </header>
      <p
        v-if="nodeState?.finishedAt"
        class="mx-4 text-xs text-muted-foreground"
      >
        {{ totalItems(nodeState) }} items
        <span
          v-if="nodeState.cacheSummary"
          class="block"
        >
          Cache · {{ nodeState.cacheSummary.hits }} hits · {{ nodeState.cacheSummary.misses }} misses ·
          {{ nodeState.cacheSummary.reused }} reused · {{ nodeState.cacheSummary.bypasses }} bypassed ·
          {{ nodeState.cacheSummary.skippedWrites }} skipped writes
          <span
            v-for="reason in nodeState.cacheSummary.reasons"
            :key="reason"
            class="block"
          >{{ cacheReason(reason) }}</span>
        </span>
        <code
          v-if="nodeState.pluginDigest"
          :title="nodeState.pluginDigest"
        > · Dev {{ nodeState.pluginDigest.slice(0, 12) }}</code>
        <template v-if="nodeState.reusedFrom">
          · Reused from an earlier execution
        </template>
        <template v-else>
          · {{ duration(nodeState.startedAt, nodeState.finishedAt) }}
          <template v-if="nodeState.attempts > 1">
            · {{ nodeState.attempts }} attempts
          </template>
          <template v-if="nodeState.errorCount">
            · {{ nodeState.errorCount }} errors
          </template>
        </template>
      </p>
      <p
        v-if="nodeState && retryingFailure"
        class="mx-4 text-xs text-muted-foreground"
      >
        Attempt {{ nodeState.attempts }} failed. Retrying at {{ formatTime(nodeState.retryAt) }}.
      </p>
      <ExecutionError
        v-if="resultRunId && (nodeError || nodeState?.status === 'failed')"
        :key="`${resultRunId}:${nodeId}`"
        ref="errorPanel"
        :title="errorTitle"
        :message="nodeError"
        :details="errorDetails"
        class="mx-4 mt-2"
      >
        <template
          v-if="errorLine || (nodeState?.error && assistant)"
          #actions
        >
          <Button
            v-if="errorLine"
            variant="link"
            size="sm"
            class="h-auto p-0"
            @click="goToErrorLine"
          >
            Go to line {{ errorLine }}
          </Button>
          <Button
            v-if="nodeState?.error && assistant"
            variant="link"
            size="sm"
            class="h-auto p-0"
            @click="assistant?.({ purpose: AssistantPurpose.EXPLAIN, nodeId, prompt: 'Explain this node error and suggest how to resolve it.' })"
          >
            Explain error
          </Button>
        </template>
      </ExecutionError>
      <Alert
        v-else-if="compilationWait"
        role="status"
        class="mx-4 mt-2 w-auto shrink-0 border-info/35 bg-info/5 py-2 text-info"
      >
        <Info aria-hidden="true" />
        <AlertDescription class="text-foreground wrap-anywhere">
          {{ nodeState?.error }}
        </AlertDescription>
      </Alert>
      <ChildRuns
        v-if="resultRunId && (nodeType?.type === 'core.executeFlow' || nodeType?.type === 'ai.agent' || nodeType?.type === 'core.loop')"
        :iteration="nodeType?.type === 'core.loop' && nodeType.behaviorVersion === 2 && (config.mode === 'condition' || config.mode === 'pagination')"
        :stop-reason="nodeState?.status === 'succeeded' ? (config.mode === 'condition' && config.check !== 'while' ? 'Until returned true' : 'Continue condition returned false') : nodeState?.error"
        :batches="config.mode === 'batches' || nodeType?.type === 'core.loop'"
        :active="resultRunId === runId && !runFinished"
        :run-id="resultRunId"
        :node-id="nodeId"
        :version="version"
      />
      <p
        v-if="usage"
        class="mx-4 text-xs text-muted-foreground"
      >
        {{ usage }}
      </p>
      <div
        v-if="!note && !readonly && (canMap || nodeType?.trigger || pinned)"
        class="mx-4 mt-2 flex flex-wrap gap-1"
      >
        <Button
          v-if="canMap || nodeType?.trigger"
          size="sm"
          :disabled="busy || !!testProblem"
          :aria-describedby="testProblem ? `${editorId}-test` : undefined"
          @click="test"
        >
          <Play /> {{ testPackageFlow ? 'Test flow from here' : 'Test this node' }}
        </Button>
        <Button
          v-if="canRunFrom"
          size="sm"
          variant="outline"
          @click="emit('run-from')"
        >
          <SkipForward /> Run from here
        </Button>
      </div>
      <p
        v-if="!note && !readonly && testProblem && !busy && (canMap || nodeType?.trigger || pinned)"
        :id="`${editorId}-test`"
        class="mx-4 mt-2 flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground"
      >
        <span>{{ testProblem.reason }}</span>
        <Button
          v-if="testProblem.fix === 'unpin'"
          size="sm"
          variant="link"
          class="h-auto p-0 text-xs"
          @click="emit('unpin')"
        >
          <PinOff /> Unpin
        </Button>
        <span v-else-if="testProblem.fix === 'refresh'">Use {{ input ? 'Refresh input' : 'Load input' }} to test this node.</span>
      </p>
      <p
        v-else-if="!note && !readonly && debugging && !busy && canMap"
        class="mx-4 mt-2 text-xs text-muted-foreground"
      >
        Test this node uses {{ input?.label }} and can perform external actions.
      </p>
      <Tabs
        v-model="tab"
        class="px-4 py-3"
      >
        <TabsList class="@container h-auto w-full shrink-0 flex-wrap [&>[role=tab]]:h-auto @max-[32rem]:[&_svg]:hidden @max-[26rem]:[&>[role=tab]]:px-1">
          <TabsTrigger value="params">
            <SlidersHorizontal aria-hidden="true" />
            {{ note ? 'Note' : 'Parameters' }}
          </TabsTrigger>
          <TabsTrigger
            v-if="!note && !lookupBody && (nodeType?.type !== 'core.cache' || lookupMode(config))"
            value="settings"
          >
            <Settings aria-hidden="true" />
            Settings
          </TabsTrigger>
          <TabsTrigger value="description">
            <Info aria-hidden="true" />
            Description
          </TabsTrigger>
          <TabsTrigger
            v-if="!note && !canMap"
            value="input"
          >
            <LogIn aria-hidden="true" />
            Input
          </TabsTrigger>
          <TabsTrigger
            v-if="!note"
            value="output"
          >
            <LogOut aria-hidden="true" />
            Output
          </TabsTrigger>
          <TabsTrigger
            v-if="resultRunId && nodeType?.type === 'ai.agent'"
            value="trace"
          >
            <Activity aria-hidden="true" />
            Trace
          </TabsTrigger>
        </TabsList>
        <slot name="route-preview" />
        <TabsContent value="description">
          <DescriptionPanel
            :description="description"
            :readonly="readonly"
            @change="emit('update:description', $event)"
            @flush="emit('flush-note')"
          />
        </TabsContent>
        <TabsContent value="params">
          <details
            v-if="!readonly"
            :open="!narrowScreen"
            class="mb-3 space-y-3"
          >
            <summary class="cursor-pointer py-2 text-sm font-medium sm:hidden">
              Display name and node ID
            </summary>
            <div class="space-y-1">
              <label
                :for="`display-name-${nodeId}`"
                class="text-sm font-medium"
              >Display name</label>
              <Input
                :id="`display-name-${nodeId}`"
                :model-value="name ?? ''"
                :placeholder="note?.type.title ?? nodeType?.displayName"
                maxlength="120"
                @update:model-value="emit('update:name', String($event))"
              />
            </div>
            <div
              role="group"
              :aria-labelledby="`${editorId}-node-id`"
              class="space-y-1 text-sm"
            >
              <span
                :id="`${editorId}-node-id`"
                class="font-medium"
              >Node ID</span>
              <div class="flex items-center gap-1">
                <code class="min-w-0 flex-1 wrap-anywhere">{{ nodeId }}</code>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label="Copy node ID"
                  title="Copy node ID"
                  @click="copyId"
                >
                  <Copy />
                </Button>
                <Button
                  variant="outline"
                  size="sm"
                  aria-label="Change node ID…"
                  :disabled="!!idProblem"
                  :aria-describedby="`${editorId}-node-id-help`"
                  @click="emit('change-id')"
                >
                  Change…
                </Button>
              </div>
              <p
                :id="`${editorId}-node-id-help`"
                class="text-xs text-muted-foreground wrap-anywhere"
              >
                <template v-if="idProblem">
                  {{ idProblem }}
                </template>
                <template v-else>
                  Used in expressions, such as <code>$('{{ nodeId }}')</code>.
                </template>
              </p>
            </div>
          </details>
          <Button
            v-if="canMap"
            class="mb-3"
            variant="outline"
            size="sm"
            :aria-controls="mappingPaneId"
            :aria-expanded="paneVisible"
            @click="toggleMapping"
          >
            {{ paneVisible ? 'Hide input' : 'Show input' }}
          </Button>
          <p
            v-if="warning"
            role="status"
            class="mb-3 rounded-md border border-warning/60 bg-warning/10 p-2 text-sm wrap-anywhere"
          >
            <strong>Check configuration:</strong> {{ warning }}
          </p>
          <p
            v-if="legacyDatabase(nodeType?.type, nodeType?.behaviorVersion) || (nodeType?.type === 'core.internal_table' && (nodeType.behaviorVersion ?? 1) === 1)"
            class="mb-3 text-sm text-muted-foreground"
          >
            <template v-if="nodeType?.type === 'core.internal_table'">
              Select Rows always paginates in v1. Turning pagination off requires Internal Table v2.
            </template>
            <template v-else>
              Row Exists requires database node v2.
            </template>
            <template v-if="(latestVersion ?? 1) < 2">
              This server offers only legacy operations. Ask an administrator to check deployment versions and protocol activation in Workers.
            </template>
            <template v-else-if="readonly">
              Open an editable draft to preview the upgrade.
            </template>
            <template v-else>
              Use the upgrade preview above to review the change.
            </template>
          </p>
          <NodeConfigPanel
            ref="parameters"
            :config-error="configError || (nodeType?.type === 'core.screenText' ? testError : undefined)"
            :input-count="inputCount"
            :node-id="nodeId"
            :node-name="name"
            :node-type="nodeType"
            :compiling="compiling"
            :config="config"
            :readonly="readonly"
            :code-line="codeLine"
            :code-error="codeError"
            :run-id="input?.runId ?? resultRunId"
            :workflow-chat-input="workflowChatInput"
            @use-inline-loop="emit('use-inline-loop')"
            @flush-note="emit('flush-note')"
            @code-line-shown="codeLine = undefined"
            @update:config="emit('update:config', $event)"
          />
          <slot
            v-if="nodeType?.trigger && !readonly"
            name="trigger-input"
            :insert="insertTriggerField"
          />
          <slot name="parameters" />
        </TabsContent>
        <TabsContent
          v-if="!lookupBody && (nodeType?.type !== 'core.cache' || lookupMode(config))"
          value="settings"
        >
          <NodeSettingsPanel
            :settings="settings"
            :can-emit-empty-success="!!nodeType && outputPorts(nodeType, config, undefined, runtimePorts).some((port) => port !== ERROR)"
            :filters-rows="rowExistsFilters(nodeType?.type, config)"
            :readonly="readonly"
            @update="emit('update:settings', $event)"
          />
        </TabsContent>
        <!-- Reka unmounts inactive tabs, so only the visible side loads data. -->
        <TabsContent
          v-if="!canMap"
          value="input"
          class="space-y-3"
        >
          <template v-if="input">
            <div
              v-if="input.label"
              class="flex flex-wrap items-center gap-2 text-xs"
            >
              <SegmentedControl
                v-if="inputs.length > 1"
                aria-label="Input version"
                :model-value="input.value"
                :options="choices(inputs)"
                @update:model-value="chooseInput"
              />
              <span class="font-medium">{{ input.label }}</span>
            </div>
            <RunDataPanel
              v-model:highlighted="highlighted"
              :run-id="input.runId"
              :local-sources="inputItems"
              :node-id="nodeId"
              side="input"
              :version="input.version"
              :is-trigger="nodeType?.trigger"
            />
          </template>
          <p
            v-else
            class="text-sm text-muted-foreground"
          >
            {{ looking ? 'Looking for recent data…' : missing ? 'Not in this execution.' : 'No input data yet.' }}
          </p>
        </TabsContent>
        <TabsContent
          value="output"
          class="space-y-3"
        >
          <template v-if="output">
            <div
              v-if="output.label"
              class="flex flex-wrap items-center gap-2 text-xs"
              role="group"
              aria-label="Output source"
            >
              <SegmentedControl
                v-if="outputs.length > 1"
                aria-label="Output version"
                :model-value="output.value"
                :options="choices(outputs)"
                @update:model-value="chooseOutput"
              />
              <span
                v-if="outputs.length === 1 || output.value !== 'pinned'"
                class="font-medium"
              >{{ output.label }}</span>
              <span
                v-if="output.stale"
                class="rounded-sm border border-warning/60 bg-warning/10 px-1.5 py-0.5"
                :title="output.stale"
              >Outdated</span>
              <span
                v-if="output.stale"
                class="text-muted-foreground"
              >{{ output.stale }}</span>
            </div>
            <RunDataPanel
              :key="`${outputJump}:${output.value}`"
              v-model:highlighted="highlighted"
              :run-id="output.runId"
              :local-sources="output.sources"
              :node-id="nodeId"
              side="output"
              :version="version"
              :can-pin="!readonly"
            />
          </template>
          <p
            v-else
            class="text-sm text-muted-foreground"
          >
            {{ looking ? 'Looking for recent data…' : missing ? 'Not in this execution.' : 'No output yet. Test this node or execute the flow.' }}
          </p>
        </TabsContent>
        <TabsContent
          v-if="resultRunId && nodeType?.type === 'ai.agent'"
          value="trace"
        >
          <AgentTrace
            :run-id="resultRunId"
            :node-id="nodeId"
            :version="version"
          />
        </TabsContent>
      </Tabs>
    </aside>
  </NodeDetailsLayout>
</template>
