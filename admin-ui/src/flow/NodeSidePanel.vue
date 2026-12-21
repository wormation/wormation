<script setup lang="ts">
import { Activity, LogIn, LogOut, Maximize2, Minimize2, PinOff, Play, Settings, SlidersHorizontal, StepForward, Trash2, X } from '@lucide/vue'
import { useStorage } from '@vueuse/core'
import { computed, inject, nextTick, provide, ref, shallowRef, useId, useTemplateRef, watch } from 'vue'
import { toast } from 'vue-sonner'

import NodeIcon from '@/components/NodeIcon.vue'
import StatusBadge from '@/components/StatusBadge.vue'
import SimpleSelect, { type Option } from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import type { NodeSettings, NodeType } from '@/gen/wormation/v1/flow_pb'
import type { NodeRunState } from '@/gen/wormation/v1/run_pb'
import { AssistantPurpose } from '@/gen/wormation/v1/assistant_pb'
import { notifyError } from '@/lib/errorNotifications'

import NodeConfigPanel from './NodeConfigPanel.vue'
import NodeDetailsLayout from './NodeDetailsLayout.vue'
import { stickyNote } from './stickyNote'
import NodeSettingsPanel from './NodeSettingsPanel.vue'
import PanelResizeHandle from './PanelResizeHandle.vue'
import RunDataPanel from './RunDataPanel.vue'
import type { LocalSource } from './pins'
import ExecutionError from './ExecutionError.vue'
import ChildRuns from './ChildRuns.vue'
import AgentTrace from './AgentTrace.vue'
import { duration, formatTime, totalItems } from './runview'
import { editorAssistant } from './assistant'
import { categoryStyle } from './nodeCategories'
import { type Config, ERROR, isDatabaseNode, outputPorts } from './schema'
import { expressionInputPage, expressionNodes, expressionRunFields, mappingTarget, type DataField, type InputPage, type InsertMapping } from './dataMapping'

const props = defineProps<{
  nodeId: string
  warning?: string
  scheduleError?: string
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
  runId?: string
  runDataDiscarded?: boolean
  nodeState?: NodeRunState
  runError?: string
  name?: string
  pinned?: boolean
  pinPorts?: string[]
  localSources?: LocalSource[]
  pinSummary?: string
  busy?: boolean
  canTest?: boolean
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
  canAttachRecorded?: boolean
  recordedRunId?: string
  recordedWiringMatches?: boolean
  paused?: boolean
}>()
const emit = defineEmits<{
  upgrade: [type?: string, samples?: unknown[]]
  'flush-note': []
  'update:config': [Config]; 'update:settings': [NodeSettings]; 'update:name': [string]
  'use-inline-loop': []
  run: [action: 'input' | 'test']; managePins: []
  'update:input-trigger': [id?: string]
  close: []; delete: []; 'attach-recorded': []
}>()

const tab = ref('params')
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
const errorPanel = useTemplateRef<InstanceType<typeof ExecutionError>>('errorPanel')
const nodeError = computed(() => props.nodeState?.error.trim() ? props.nodeState.error : props.runError ?? '')
const errorTitle = computed(() => {
  if (props.nodeState?.retryAt) return 'Last attempt failed'
  if (props.nodeState?.status === 'failed') return 'Node failed'
  return 'Node error'
})
const errorDetails = computed(() => [
  { label: 'Run ID', value: props.runId ?? '' },
  { label: 'Node', value: props.name?.trim() || props.nodeType?.displayName || props.nodeId },
].filter(({ value }) => value))

const outputJump = ref(0)
function openOutput(itemIndex?: number) {
  if (itemIndex !== undefined) {
    highlighted.value = itemIndex
    outputJump.value++
  }
  if (props.runId) tab.value = 'output'
}

function openInput() {
  tab.value = canMap.value ? 'params' : 'input'
  showMapping.value = true
}

function openRecordedData() {
  // A manual RSS read can fetch a story even when the run input was empty.
  if (props.nodeType?.type === 'trigger.rss') tab.value = 'recorded-output'
  else if (props.nodeType?.trigger || !props.recordedWiringMatches) tab.value = 'recorded-input'
  else openInput()
}

function focusError() {
  errorPanel.value?.focus()
}

function openParameters() {
  tab.value = 'params'
}

defineExpose({ openOutput, openInput, openParameters, openRecordedData, focusError, validateForTest })

const assistant = inject(editorAssistant)
const showMapping = ref(true)
const inputPage = shallowRef<InputPage>()
const insertField = shallowRef<InsertMapping>()
provide(mappingTarget, (insert) => { insertField.value = insert })
provide(expressionInputPage, computed(() => {
  const page = inputPage.value
  return page?.runId === mappingRunId.value && paneVisible.value ? page : undefined
}))
provide(expressionNodes, computed(() => props.upstreamNodes))
provide(expressionRunFields, computed(() => props.triggerFields))
const mappingPaneId = useId()
const mappingHeading = useTemplateRef<HTMLHeadingElement>('mappingHeading')
const editorId = useId()
const canMap = computed(() => !note.value && !props.readonly && !props.nodeType?.trigger && !!props.inputSources.length)
const paneVisible = computed(() => tab.value === 'params' && showMapping.value && canMap.value)
const mappedHistory = computed(() => props.recordedWiringMatches ? props.recordedRunId : undefined)
const mappingRunId = computed(() => paneVisible.value ? mappedHistory.value ?? props.runId : undefined)
watch([mappingRunId, () => props.localSources], () => { inputPage.value = undefined })
watch(() => props.recordedRunId, (id) => {
  if (!id && tab.value.startsWith('recorded-')) tab.value = 'params'
})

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
const MIN_EDITOR_WIDTH = 320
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
const maxEditorWidth = computed(() => Math.min(MAX_EDITOR_WIDTH, props.maxWidth - mappingWidth.value))

async function toggleMapping(event: MouseEvent) {
  showMapping.value = !showMapping.value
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
    if (id && tab.value === 'params' && props.readonly) tab.value = 'output'
  },
  { immediate: true },
)
const version = computed(
  () => `${props.nodeState?.status ?? ''}:${props.nodeState?.finishedAt ?? ''}:${totalItems(props.nodeState)}:${!!props.runDataDiscarded}:${props.nodeState?.usageJson ?? ''}`,
)
const inputVersion = computed(() => `${props.runFinished}:${props.runDataDiscarded}`)
const usage = computed(() => {
  if (!props.nodeState?.usageJson) return undefined
  try {
    const value: unknown = JSON.parse(props.nodeState.usageJson)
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
    :key="nodeId"
    v-slot="{ expanded, toggle }"
    :title="name || nodeType?.displayName || nodeId"
    :width="editorWidth + mappingWidth"
    :horizontal="!!mappingWidth"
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
      :class="expanded ? 'max-h-[33%] border-b sm:max-h-none sm:w-[clamp(15rem,32%,36rem)] sm:border-b-0' : { 'max-h-[min(33%,15rem)] border-b': !mappingWidth }"
      :style="{ width: !expanded && mappingWidth ? `${mappingWidth}px` : undefined }"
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
        <Button
          size="sm"
          variant="outline"
          :disabled="busy || !inputTrigger || sampleBlocksLoad"
          @click="emit('run', 'input')"
        >
          <StepForward /> {{ inputRun && busy ? 'Loading input…' : 'Load input' }}
        </Button>
        <p class="text-xs text-muted-foreground">
          Runs upstream steps and stops before this node. Upstream steps can have side effects.
        </p>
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
      <ul
        v-if="!mappingRunId && !localSources"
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
      <p
        v-if="pinSummary"
        class="muted"
      >
        {{ pinSummary }}
      </p>
      <RunDataPanel
        v-if="localSources || (mappingRunId && (mappedHistory || !inputRun || runFinished))"
        :key="mappingRunId"
        :run-id="mappingRunId"
        :local-sources="localSources"
        :can-pin="!readonly && !mappedHistory && !!mappingRunId"
        :node-id="nodeId"
        side="input"
        :version="mappedHistory ? 'recorded' : inputVersion"
        :insert-field="insertField"
        mapping-only
        @sample="inputPage = $event"
      />
    </section>
    <PanelResizeHandle
      v-if="!expanded"
      side="left"
      aria-label="Resize node editor"
      :aria-controls="editorId"
      :width="editorWidth"
      :min-width="minEditorWidth"
      :max-width="maxEditorWidth"
      :style="{ marginLeft: `${mappingWidth}px` }"
      @resize="preferredEditorWidth = $event"
      @reset="preferredEditorWidth = DEFAULT_EDITOR_WIDTH"
    />
    <aside
      :id="editorId"
      class="flex min-h-0 min-w-0 flex-1 flex-col overflow-auto border-l bg-card"
    >
      <header
        class="flex items-center gap-2 px-4 pt-3 pb-1 wrap-anywhere"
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
          <strong>{{ name || note?.type.title || nodeType?.displayName || 'Unknown node' }}</strong>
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
        <StatusBadge
          v-if="!note && nodeState"
          :status="nodeState.status === 'succeeded' && nodeState.errorCount ? 'succeeded_with_errors' : nodeState.status"
        />
        <span
          v-else-if="!note && (localSources || (inputRun && runFinished))"
          class="text-xs text-muted-foreground"
        >Not run</span>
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
        v-if="nodeState?.retryAt"
        class="mx-4 text-xs text-muted-foreground"
      >
        Attempt {{ nodeState.attempts }} failed. Retrying at {{ formatTime(nodeState.retryAt) }}.
      </p>
      <ExecutionError
        v-if="runId && (nodeError || nodeState?.status === 'failed')"
        :key="`${runId}:${nodeId}`"
        ref="errorPanel"
        :title="errorTitle"
        :message="nodeError"
        :details="errorDetails"
        class="mx-4 mt-2"
      >
        <template
          v-if="nodeState?.error && assistant"
          #actions
        >
          <Button
            variant="link"
            size="sm"
            class="h-auto p-0"
            @click="assistant?.({ purpose: AssistantPurpose.EXPLAIN, nodeId, prompt: 'Explain this node error and suggest how to resolve it.' })"
          >
            Explain error
          </Button>
        </template>
      </ExecutionError>
      <ChildRuns
        v-if="runId && (nodeType?.type === 'core.executeFlow' || nodeType?.type === 'ai.agent' || nodeType?.type === 'core.loop')"
        :iteration="nodeType?.type === 'core.loop' && nodeType.behaviorVersion === 2 && (config.mode === 'condition' || config.mode === 'pagination')"
        :stop-reason="nodeState?.status === 'succeeded' ? (config.mode === 'condition' && config.check !== 'while' ? 'Until returned true' : 'Continue condition returned false') : nodeState?.error"
        :batches="config.mode === 'batches' || nodeType?.type === 'core.loop'"
        :active="!runFinished"
        :run-id="runId"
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
          :disabled="busy || !canTest"
          @click="emit('run', 'test')"
        >
          <Play /> {{ testPackageFlow ? 'Test flow from here' : 'Test this node' }}
        </Button>
        <Button
          v-if="pinPorts?.length"
          size="sm"
          variant="ghost"
          @click="emit('managePins')"
        >
          <PinOff /> Manage pins
        </Button>
      </div>
      <p
        v-if="canMap && !canTest && !busy && !recordedRunId"
        class="mx-4 mt-2 text-xs text-muted-foreground"
      >
        {{ runDataDiscarded ? 'The last run discarded its data.' : 'No reusable input is available.' }} Use Load input to get items for this node.
      </p>
      <p
        v-if="!note && recordedRunId && !paused"
        class="mx-4 mt-2 text-xs text-muted-foreground"
      >
        <template v-if="!recordedWiringMatches">
          Input wiring changed. Recorded input is available for inspection.
        </template>
        <template v-else-if="canTest && !nodeType?.trigger">
          Test this node uses recorded input and can perform external actions.
        </template>
        <template v-else-if="!nodeType?.trigger">
          Testing requires recorded input items and an enabled, unpinned node.
        </template>
      </p>
      <div
        v-if="!note && canAttachRecorded"
        class="mx-4 mt-2"
      >
        <Button
          size="sm"
          variant="secondary"
          @click="emit('attach-recorded')"
        >
          Use execution data in editor
        </Button>
      </div>
      <Tabs
        v-model="tab"
        class="px-4 py-3"
      >
        <TabsList
          v-if="!note"
          class="h-auto w-full shrink-0 flex-wrap [&>[role=tab]]:h-auto"
        >
          <TabsTrigger value="params">
            <SlidersHorizontal aria-hidden="true" />
            Parameters
          </TabsTrigger>
          <TabsTrigger value="settings">
            <Settings aria-hidden="true" />
            Settings
          </TabsTrigger>
          <TabsTrigger
            v-if="!canMap"
            value="input"
            :disabled="!runId"
          >
            <LogIn aria-hidden="true" />
            Input
          </TabsTrigger>
          <TabsTrigger
            value="output"
            :disabled="!runId"
          >
            <LogOut aria-hidden="true" />
            Output
          </TabsTrigger>
          <TabsTrigger
            v-if="recordedRunId && (nodeType?.trigger || !recordedWiringMatches)"
            value="recorded-input"
          >
            <LogIn aria-hidden="true" />
            Recorded input
          </TabsTrigger>
          <TabsTrigger
            v-if="recordedRunId"
            value="recorded-output"
          >
            <LogOut aria-hidden="true" />
            Recorded output
          </TabsTrigger>
          <TabsTrigger
            v-if="runId && nodeType?.type === 'ai.agent'"
            value="trace"
          >
            <Activity aria-hidden="true" />
            Trace
          </TabsTrigger>
        </TabsList>
        <TabsContent value="params">
          <div
            v-if="!readonly"
            class="mb-3 space-y-1"
          >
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
            v-if="(isDatabaseNode(nodeType?.type) || nodeType?.type === 'core.internal_table') && (nodeType?.behaviorVersion ?? 1) === 1"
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
            :schedule-error="scheduleError"
            :input-count="inputCount"
            :node-id="nodeId"
            :node-name="name"
            :node-type="nodeType"
            :compiling="compiling"
            :config="config"
            :readonly="readonly"
            :run-id="mappedHistory ?? runId"
            :workflow-chat-input="workflowChatInput"
            @use-inline-loop="emit('use-inline-loop')"
            @flush-note="emit('flush-note')"
            @update:config="emit('update:config', $event)"
          />
          <slot
            v-if="nodeType?.trigger && !readonly"
            name="trigger-input"
            :insert="insertTriggerField"
          />
          <slot name="parameters" />
        </TabsContent>
        <TabsContent value="settings">
          <NodeSettingsPanel
            :settings="settings"
            :can-emit-empty-success="!!nodeType && outputPorts(nodeType, config, undefined, runtimePorts).some((port) => port !== ERROR)"
            :readonly="readonly"
            @update="emit('update:settings', $event)"
          />
        </TabsContent>
        <!-- Reka unmounts inactive tabs, so only the visible side loads data. -->
        <TabsContent
          v-if="runId && !canMap"
          value="input"
        >
          <RunDataPanel
            v-model:highlighted="highlighted"
            :run-id="runId"
            :node-id="nodeId"
            side="input"
            :version="version"
            :is-trigger="nodeType?.trigger"
          />
        </TabsContent>
        <TabsContent
          v-if="runId"
          value="output"
        >
          <RunDataPanel
            :key="outputJump"
            v-model:highlighted="highlighted"
            :run-id="runId"
            :node-id="nodeId"
            side="output"
            :version="version"
            :can-pin="!readonly"
          />
        </TabsContent>
        <TabsContent
          v-if="recordedRunId && (nodeType?.trigger || !recordedWiringMatches)"
          value="recorded-input"
        >
          <RunDataPanel
            :run-id="recordedRunId"
            :node-id="nodeId"
            side="input"
            version="recorded"
            :is-trigger="nodeType?.trigger"
          />
        </TabsContent>
        <TabsContent
          v-if="recordedRunId"
          value="recorded-output"
        >
          <RunDataPanel
            :run-id="recordedRunId"
            :node-id="nodeId"
            side="output"
            version="recorded"
          />
        </TabsContent>
        <TabsContent
          v-if="runId && nodeType?.type === 'ai.agent'"
          value="trace"
        >
          <AgentTrace
            :run-id="runId"
            :node-id="nodeId"
            :version="version"
          />
        </TabsContent>
      </Tabs>
    </aside>
  </NodeDetailsLayout>
</template>
