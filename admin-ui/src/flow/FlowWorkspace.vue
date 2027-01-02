<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { create, fromJsonString, toJsonString } from '@bufbuild/protobuf'
import { Background, type Connection, ConnectionLineType, Controls, type Edge, type EdgeMouseEvent, type FinalConnectionState, type FitViewOptions, MiniMap, type Node, type NodeMouseEvent, type OnBeforeDelete, PanOnScrollMode, SelectionMode, VueFlow, useConnection, useVueFlow, useVueFlowStore } from '@xyflow/vue'
import { Archive, ArrowDown, ArrowLeft, ArrowRight, Bug, CircleHelp, CloudUpload, Download, FileClock, FileJson, History, Info, Play, Redo2, Save, Search, Settings, Square, StickyNote, TriangleAlert, Undo2 } from '@lucide/vue'
import { until, useElementBounding, useEventListener, useIntervalFn, useWindowSize } from '@vueuse/core'
import { ContextMenuContent, ContextMenuItem, ContextMenuLabel, ContextMenuPortal, ContextMenuRoot, ContextMenuTrigger } from 'reka-ui'
import { computed, defineAsyncComponent, nextTick, onMounted, onUnmounted, provide, reactive, ref, shallowRef, useId, useTemplateRef, watch, watchEffect } from 'vue'
import { onBeforeRouteLeave, onBeforeRouteUpdate, useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import '@xyflow/vue/dist/style.css'
import { type SaveOutcome, useDraftSync } from './useDraftSync'
import { draftDiff } from './draftDiff'

import EnvironmentSelect from '@/components/EnvironmentSelect.vue'
import JsonTextarea from '@/components/JsonTextarea.vue'
import { errorMessage, flowClient, packageClient, runClient, versionClient } from '@/api/client'
import PluginUpgradeReview from './PluginUpgradeReview.vue'
import { usePluginUpgradeCount } from './usePluginUpgradeCount'
import { useAppAssistant } from '@/composables/useAppAssistant'
import { notifyError } from '@/lib/errorNotifications'
import StatusBadge from '@/components/StatusBadge.vue'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import { useConfirm } from '@/composables/useConfirm'
import { packageEditQuery } from '@/composables/usePackageDraftNavigation'
import { registerQuickActions } from '@/composables/useQuickActions'
import { AssistantPurpose } from '@/gen/wormation/v1/assistant_pb'
import { type Flow, type FlowFolder, FlowSchema, type FlowSettings, FlowSettingsSchema, type NodeSettings } from '@/gen/wormation/v1/flow_pb'
import { HistoricalRunMode } from '@/gen/wormation/v1/run_pb'
import { setPageTitle } from '@/lib/pageTitle'
import { useFlowStore } from '@/stores/flows'
import { useAuthStore } from '@/stores/auth'
import { useRunStore } from '@/stores/run'
import { sqlRunContext } from './fields/sqlRun'

import CanvasFooter from './CanvasFooter.vue'
import DebugPanel from './DebugPanel.vue'
import RunTracePanel from './RunTracePanel.vue'
import CanvasErrorBanner from './CanvasErrorBanner.vue'
import ExecutionError from './ExecutionError.vue'
import ExecutionsDrawer from './ExecutionsDrawer.vue'
import FlowBreadcrumbs from './FlowBreadcrumbs.vue'
import FlowEdge from './FlowEdge.vue'
import FlowIcon from './FlowIcon.vue'
import FlowNode from './FlowNode.vue'
import ManagePins from './ManagePins.vue'
import NodeIdDialog from './NodeIdDialog.vue'
import { capturePins, pinActions, pinnedSources, planPins, readPins, validatePins, type Pins } from './pins'
import { canvasRun, type DataView, dataLabel } from './nodeData'
import { ancestors, changedSteps, hasBinary, hasOutput, inputItems, markFlow, markGraph, pinDigest } from './runSources'
import { type DebugSession, type RunView, toRecord, useRunSources } from './useRunSources'
import { NOTE_INITIAL_WIDTH, noteSize } from './stickyNote'
import type { ResizeParams } from '@xyflow/vue'
import { useNodeDiagnostics } from './nodeDiagnostics'
import { downloadFlow, resetPreviewPolicy } from './exportFlow'
import { remapDecision } from './fields/decisions'
import FlowRowMenu, { type RowAction } from './FlowRowMenu.vue'
import DebugSessionBar from './DebugSessionBar.vue'
import PinnedNodes from './PinnedNodes.vue'
import FlowSettingsDialog from './FlowSettingsDialog.vue'
import NodeActions from './NodeActions.vue'
import NodePalette from './NodePalette.vue'
import { executeFlow as executeKind, extractBody, extractLoop, inlineSubflow, wrapLoop } from './itemLoop'
import { extractStep, isProcessingStep } from './extractStep'
import { folderPath } from './directory'
import { changeMode, controlled, loopContext, preset } from './iteration'
import FrameNode from './FrameNode.vue'
import AttachedDescription from './AttachedDescription.vue'
import DescriptionPreview from './DescriptionPreview.vue'
import { descriptionLayout } from './descriptionLayout'
import LinkPanel from './LinkPanel.vue'
import { isLink, leadsTo, linkAllowed, linkEdge, linkPeers, type LinkRole, linkRole, linkWire, unpairedLinks, withPeers } from './links'
import { absolute, arrangeFrames, CACHE, descendants, GROUP, LOOP, members, ownsBody, steps, type Tile } from './frames'
import { cacheInputs, cacheStep, checkCacheReferences, lookupInputs, lookupMode, wrapCache } from './cache'
import QuickAddPopup from './QuickAddPopup.vue'
import NodeSidePanel from './NodeSidePanel.vue'
import OutputOrderPanel from './OutputOrderPanel.vue'
import { outputOrder, reorderOutputs, type OutputOrder } from './outputOrder'
import PluginReplacement from './PluginReplacement.vue'
import PackageMemberTestDialog from './PackageMemberTestDialog.vue'
import TriggerInput from './TriggerInput.vue'
import TriggerPanel from './TriggerPanel.vue'
import VersionDialog from './VersionDialog.vue'
import { type EdgeData, NODE_COMPONENT, type NodeData, fromGraph, graphEdge, nextNodeId, parseConfig, port, toGraph } from './convert'
import { debugEntries, debugLogNames, edgeItems, failedNode, formatTime, isActive, LOG_NODE_TYPE } from './runview'
import { editorEnvironment } from './environment'
import { editorTimezone, flowZone } from './timezone'
import { type AssistantEntry, editorAssistant, expressionDraft } from './assistant'
import { mappingContext, mappingNeighbors } from './fields/mapping'
import { connectionAvailable, insertionPorts, sameConnection, splitEdge } from './connections'
import { connectedOnSide, copyGraph, duplicateGraph, EditorHistory, type IdChange, layoutGraph, layouts, type LayoutAxis, preservesTrigger } from './editorCommands'
import { type Config, DRAG_TYPE, bypassPort, defaultConfig, existsLoopHint, hasLocalExistsPorts, hasRuntimePorts, inputPorts, isCallbackTrigger, isPlugin, LINK_IN, LINK_OUT, outputPorts, parameterExpression, rowExistsBranches, rowExistsFilterVersion, setParameterExpression, supportsRowExistsFilter } from './schema'
import type { PortNeed } from './nodeSearch'
import { flowPackage } from './packageContext'
import { type QuickAddLink, type XY, inputPortFree, outputKey, overlaps, placeAtPoint, quickAddConnection, quickAddKey } from './quickAdd'
import { rememberNodeType } from './recentNodes'
import { freshData, replaceable, replacementChoices, replacementEdges } from './replaceNode'
import { useTriggerSamples, type SampleAction, type SampleTrigger } from './triggerSamples'

const props = defineProps<{ id: string }>()
const route = useRoute()
const router = useRouter()
const store = useFlowStore()
const run = useRunStore()
const { screenToFlowPosition, flowToScreenPosition, fitView, getViewport, setViewport, setCenter, getInternalNode, updateNodeInternals, addSelectedNodes, addSelectedEdges, resetSelectedElements, deleteElements } = useVueFlow<Node<NodeData>, Edge<EdgeData>>()
const auth = useAuthStore()
const confirm = useConfirm()
const flowState = useVueFlowStore()
const multiSelectKeys = ['Shift', 'Meta', 'Control']
const ZOOM_KEYS = ['Meta', 'Control']
const FIT_VIEW_OPTIONS = { maxZoom: 1 }
const initialFitOptions = shallowRef<FitViewOptions<Node<NodeData>>>(FIT_VIEW_OPTIONS)
const arrowId = `flow-arrow-${useId()}`
const arrowColors = { main: 'var(--flow-edge-color)', routed: 'var(--success)', error: 'var(--destructive)' }

const loaded = ref(false)
const loadError = ref('')
const name = ref('')
const icon = ref<string>()
const packageName = ref('')
const packageSnapshot = ref(false)
provide(flowPackage, packageName)
watchEffect(() => {
  if (route.name === 'flow' && route.params.id === props.id) {
    const fallbackTitle = route.meta.title
    setPageTitle(name.value.trim() || fallbackTitle)
  }
}, { flush: 'post' })
const enabled = ref(false)
const draftVersion = ref(0n)
const publishedVersion = ref(0n)
const showVersions = ref(false)
const versionMode = ref<'history' | 'publish'>('history')
const activating = ref(false)
const nodes = ref<Node<NodeData>[]>([])
const nodeWarnings = useNodeDiagnostics(nodes)
const edges = ref<Edge<EdgeData>[]>([])
const canvasNodes = computed(() => new Map(nodes.value.map(n => [n.id, n])))
const attachments = computed(() => descriptionLayout(canvasNodes.value))
watch(canvasNodes, (current, previous) => {
  const revealed = [...current.values()].filter(n => !n.hidden && previous.get(n.id)?.hidden)
  if (revealed.length) void nextTick(() => updateNodeInternals(revealed.map(n => n.id)))
})
const frameCounts = computed(() => {
  const counts = new Map<string, number>()
  for (const n of nodes.value) if (n.parentId) counts.set(n.parentId, (counts.get(n.parentId) ?? 0) + 1)
  return counts
})
function arrange() {
  ;({ nodes: nodes.value, edges: edges.value } = arrangeFrames(nodes.value, edges.value))
}
watch(() => {
  const frames = nodes.value.filter(n => ownsBody(n.data.type) || n.data.type === GROUP)
  if (!frames.length && !nodes.value.some(n => n.parentId)) return ''
  return JSON.stringify([frames.map(n => [n.id, n.data.config.collapsed, members(n)]), nodes.value.map(n => n.id), edges.value.map(e => e.id)])
}, key => { if (key) arrange() })
provide(mappingContext, computed(() => ({
  flowId: props.id,
  flowName: name.value,
  clearCache: selectedId.value && canClearCache(selectedId.value) ? clearCache : undefined,
  previewDraft: packageName.value ? undefined : draft,
  newNode: !savedNodeIds.value.has(selectedId.value ?? ''),
  ...mappingNeighbors(selectedId.value, nodes.value, edges.value),
})))
const breakpoints = shallowRef(new Set<string>())
const honorBreakpoints = ref(false)
const markedNodeIds = computed(() => nodes.value.filter(node => breakpoints.value.has(node.id) && !isCacheBody(node.id)).map(node => node.id))
const continuing = ref(false)
const selectedId = ref<string>()
const detailsOpen = ref(false)
const selectedEdgeId = ref<string>()
const canvas = ref<HTMLElement>()
const palette = ref<InstanceType<typeof NodePalette>>()
const nodePanel = ref<InstanceType<typeof NodeSidePanel>>()
const { width: windowWidth } = useWindowSize({ includeScrollbar: false })
const { left: canvasLeft } = useElementBounding(canvas, { windowScroll: false })
// Leave space for the canvas after accounting for the palette's current width.
const maxNodePanelWidth = computed(() => Math.max(0, Math.floor((windowWidth.value - canvasLeft.value) * 0.8)))
const nodeMenu = ref<{ id: string; point?: { x: number; y: number } }>()
const canvasMenuPoint = ref<XY>()
const saving = ref(false)
const starting = ref(false)
const showExecutions = ref(false)
let executionRequest: AbortController | undefined
const showDebug = ref(false)
const debugTab = ref<'trace' | 'logs'>('logs')
function openHistoryTab(tab: 'trace' | 'logs') {
  if (showDebug.value && debugTab.value === tab) {
    closeDebug()
    return
  }
  debugTab.value = tab
  traceJump.value = undefined
  showDebug.value = true
}
const traceJump = ref<{ nodeId: string; key: number }>()
const debugPanelId = useId()
const debugRun = shallowRef<{ id: string; names: ReadonlyMap<string, string> }>()
const parkedDebugRun = shallowRef<typeof debugRun.value>()
const partialRun = shallowRef<{
  id: string
  nodeId: string
  action: 'input' | 'test'
  sample?: { id: string; wiring: string }
}>()
const inputTrigger = ref<string>()
watch(() => props.id, () => { inputTrigger.value = undefined })
const showInput = ref(false)
const runAfterInputEdit = shallowRef<() => Promise<void>>()
const showMemberTest = ref(false)
const memberTestTrigger = ref<string>()
const memberInputLoad = shallowRef<{ draft: Flow; nodeId: string; items: string; environment: string }>()
const memberSamples = ref({ items: '[{}]', environment: 'default' })
const showSettings = ref(false)
const showSearch = ref(false)
const canvasSearch = ref('')
const minimap = ref(true)
const history = reactive(new EditorHistory())
const applyingHistory = ref(false)
const dragging = ref(false)
const resizing = shallowRef<ResizeParams>()
const multi = computed(() => nodes.value.filter(n => n.selected).length > 1)
let noteTimer: ReturnType<typeof setTimeout> | undefined
onUnmounted(() => clearTimeout(noteTimer))
/** Set while one edit spans several ticks (node, then its edge) so it records one history entry. */
const batching = ref(false)
const AssistantPanel = defineAsyncComponent(() => import('./AssistantPanel.vue'))
const assistantOpen = ref(false)
const assistantEntry = ref<AssistantEntry>()
const { available: assistantAvailable, openEditor } = useAppAssistant()
onMounted(() => {
  openEditor.value = () => openAssistant({
    purpose: readonly.value ? AssistantPurpose.EXPLAIN : AssistantPurpose.EDIT,
    nodeId: selectedId.value,
  })
})
onUnmounted(() => { openEditor.value = undefined })
const flowSettings = ref(create(FlowSettingsSchema))
const watchedTenantZone = ref('')
const executionZone = ref<string>()
const tenantZone = computed(() => watchedTenantZone.value || auth.activeTenant?.timezone || 'UTC')
const timezone = computed(() => executionZone.value
  ? { preference: executionZone.value, effective: executionZone.value, source: 'Recorded run' }
  : flowZone(flowSettings.value.timezone, tenantZone.value))
provide(editorTimezone, timezone)
provide(editorEnvironment, computed(() => flowSettings.value.environment))
const settingsDialog = useTemplateRef('settingsDialog')
const openLimits = ref(false)
const folderId = ref('')
const folders = ref<FlowFolder[]>([])
const knownTags = ref<string[]>([])
const loadingFolders = ref(false)
const archivingFlow = ref(false)
const archivedAt = ref('')

async function loadFolderCatalogue() {
  const result = await flowClient.listFlowFolders({})
  folders.value = result.folders
  knownTags.value = result.tags
}

async function openSettings(limits = false) {
  openLimits.value = limits
  showSettings.value = true
  if (readonly.value) return
  loadingFolders.value = true
  try {
    await loadFolderCatalogue()
  } catch (error) {
    notifyError('Could not load folders and tags', { error })
  } finally {
    loadingFolders.value = false
  }
}

let settingsSave = 0
/** Saves the draft with new settings. Unless that succeeds, the canvas keeps its previous settings. */
async function saveSettings(next: FlowSettings, progress: (message: string) => void): Promise<SaveOutcome> {
  flushNote()
  const attempt = ++settingsSave
  await until(saving).toBe(false)
  if (attempt !== settingsSave) return { status: 'blocked', message: 'The flow was closed.' }
  const previous = flowSettings.value
  batching.value = true
  flowSettings.value = next
  const sent = snapshot()
  let outcome = await sync.save('dialog')
  if (outcome.status === 'uncertain') {
    progress('Checking whether the draft was saved…')
    outcome = await sync.settled(sent)
  }
  if (attempt !== settingsSave) return outcome
  if (outcome.status === 'saved') recordHistory()
  else flowSettings.value = previous
  await nextTick()
  batching.value = false
  return outcome
}

function keepSettings(next: FlowSettings) {
  settingsSave++
  batching.value = false
  flowSettings.value = next
  showSettings.value = false
  recordHistory()
}

async function archiveFlow() {
  if (readonly.value || packageName.value || settingsDialog.value?.busy || saving.value || archivingFlow.value) return
  const id = props.id
  archivingFlow.value = true
  try {
    const accepted = await confirm({
      title: 'Archive flow',
      message: `Archive “${name.value.trim() || 'Untitled flow'}”? New runs will be blocked and execution history will remain available.`
        + (unsaved.value || settingsDialog.value?.dirty ? ' Unsaved changes will be discarded.' : ''),
      confirmLabel: 'Archive',
    })
    if (!accepted || route.params.id !== id) return
    await flowClient.archiveFlow({ id })
    if (route.params.id !== id) return
    // The archive confirmation already covered discarding the editor draft.
    savedSnapshot.value = snapshot(stash.value)
    showSettings.value = false
    await nextTick()
    toast.success('Flow archived')
    await router.replace({ name: 'flows' })
  } catch (error) {
    notifyError('Could not archive the flow', { error })
  } finally {
    archivingFlow.value = false
  }
}

// While a past execution is open, the editable graph is parked here.
const stash = ref<{ nodes: Node<NodeData>[]; edges: Edge<EdgeData>[] }>()
const readonly = computed(() => !!stash.value || !!archivedAt.value || packageSnapshot.value || !auth.editor)
const canAddStickyNote = computed(() => loaded.value && !readonly.value && store.typeMap.has('core.note'))
const activeEdge = computed(() =>
  !readonly.value && loaded.value && selectedEdgeId.value && !selectedId.value
    ? edges.value.find((edge) => edge.selected && edge.id === selectedEdgeId.value)
    : undefined,
)

const selected = computed(() => nodes.value.find((n) => n.id === selectedId.value))
// --- links ------------------------------------------------------------------
const kindOf = (id: string) => canvasNodes.value.get(id)?.data.type
const unpaired = computed(() => unpairedLinks(nodes.value, edges.value))
const warningFor = (id: string) => unpaired.value.get(id) ?? nodeWarnings.value.get(id)
/** Links stay hidden until one of their ends or the line itself is selected. */
const linkHidden = (edge: Edge) => isLink(edge, kindOf) && edge.id !== selectedEdgeId.value
  && ![edge.source, edge.target].some(id => id === selectedId.value || canvasNodes.value.get(id)?.selected)
// Like a collapsed frame, this is canvas state: saving and undo ignore it.
watch(() => edges.value.filter(edge => !!edge.hidden !== linkHidden(edge)).map(edge => edge.id).join('\n'), stale => {
  if (stale) edges.value = edges.value.map(edge => !!edge.hidden === linkHidden(edge) ? edge : { ...edge, hidden: !edge.hidden })
}, { immediate: true })
const linkNames = (id: string, role: LinkRole) => linkPeers(id, role, edges.value).map(peer => ({ id: peer, name: nodeName(peer) }))
const selectedLink = computed(() => {
  const node = selected.value
  const role = linkRole(node?.data?.type)
  if (!node || !role) return
  const other = role === 'out' ? LINK_IN : LINK_OUT
  return {
    role, peers: linkNames(node.id, role), canCreate: store.typeMap.has(other),
    choices: nodes.value.filter(n => n.data.type === other).map(({ id }) => ({ id, name: nodeName(id) })),
  }
})

function linkProblem(id: string, role: LinkRole, peer: string, wires: Edge<EdgeData>[]) {
  const edge = linkEdge(id, role, peer)
  if (leadsTo(edge.target, edge.source, wires)) return 'This would lead back to the same Link Out.'
  if (!validConnection(edge, wires)) return 'A loop body cannot branch or share its steps.'
}

/** Check `peer` together with the pairings that are already picked. */
function peerProblem(id: string, role: LinkRole, peer: string, picked: string[]) {
  if (linkPeers(id, role, edges.value).includes(peer)) return
  return linkProblem(id, role, peer, withPeers(id, role, picked, edges.value, kindOf))
}

/** Pairings, and the other end if it is new, change in one edit. */
function applyPeers(id: string, role: LinkRole, picked: string[], create: boolean) {
  const node = canvasNodes.value.get(id)
  if (readonly.value || !node || linkRole(node.data.type) !== role) return
  const current = linkPeers(id, role, edges.value)
  let next = withPeers(id, role, picked.filter(peer => current.includes(peer)), edges.value, kindOf)
  for (const peer of picked) {
    if (current.includes(peer)) continue
    const problem = canvasNodes.value.has(peer) ? linkProblem(id, role, peer, next) : 'This node was removed.'
    if (problem) {
      toast.error(`Could not link ${nodeName(peer)}. ${problem}`)
      return
    }
    next = [...next, linkEdge(id, role, peer)]
  }
  if (create) {
    const type = role === 'out' ? LINK_IN : LINK_OUT
    if (!store.typeMap.has(type)) return
    if (loopOwner(id) && picked.length) {
      toast.error('A loop body cannot branch or share its steps.')
      return
    }
    const { x, y } = absolute(node, canvasNodes.value)
    const added = linkNode(type, { x: x + (role === 'out' ? 280 : -280), y })
    nodes.value = [...nodes.value, added]
    next = [...next, linkEdge(id, role, added.id)]
    rememberNodeType(type)
  }
  edges.value = next
}

function linkNode(type: string, { x, y }: XY, others: XY[] = []): Node<NodeData> {
  const taken = [...nodes.value.filter(n => n.data.type !== 'core.note' && n.data.type !== GROUP)
    .map(n => ({ position: absolute(n, canvasNodes.value) })), ...others.map(position => ({ position }))]
  let spot = { x, y }
  for (let i = 1; i <= 20 && overlaps(spot, taken); i++) spot = { x, y: y + (i % 2 ? 1 : -1) * Math.ceil(i / 2) * 130 }
  const nodeType = store.typeMap.get(type)
  return {
    id: nextNodeId(type, nodes.value.map(n => n.id)), type: NODE_COMPONENT, position: spot,
    data: { type, behaviorVersion: nodeType?.behaviorVersion, config: defaultConfig(nodeType), disabled: false },
  }
}

function linkedWire(edge: Edge<EdgeData>) {
  const source = canvasNodes.value.get(edge.source)?.data
  const target = canvasNodes.value.get(edge.target)?.data
  if (readonly.value || !source || !target || !store.typeMap.has(LINK_OUT) || !store.typeMap.has(LINK_IN)
    || boundLoop(edge.target)) return
  const taken = nodes.value.map(n => n.id)
  const ids = { out: nextNodeId(LINK_OUT, taken), in: nextNodeId(LINK_IN, taken) }
  const next = linkWire(edges.value, edge, ids, outputPorts(typeOf(edge.source), source.config, source.settings, source.runtimePorts),
    typeOf(edge.target), target.config, kindOf)
  return next && { ids, next }
}

function convertToLink(id: string) {
  const edge = activeEdge.value
  const plan = edge?.id === id ? linkedWire(edge) : undefined
  const source = edge && canvasNodes.value.get(edge.source)
  const target = edge && canvasNodes.value.get(edge.target)
  if (!plan || !source || !target) return
  closeQuickAdd()
  const from = absolute(source, canvasNodes.value)
  const to = absolute(target, canvasNodes.value)
  const out = linkNode(LINK_OUT, { x: from.x + (source.measured?.width ?? 108) + 60, y: from.y })
  const into = linkNode(LINK_IN, { x: to.x - 168, y: to.y }, [out.position])
  // Both refs change in the same tick; the snapshot watcher records one edit.
  nodes.value = [...nodes.value.map(n => n.selected ? { ...n, selected: false } : n), { ...out, selected: true }, into]
  edges.value = plan.next.map(e => e.selected ? { ...e, selected: false } : e)
  selectedEdgeId.value = undefined
  selectedId.value = out.id
  canvas.value?.focus({ preventScroll: true })
}

/** Selects a node, pans to it and focuses it. Changes nothing in the draft. */
async function goToNode(id: string) {
  const node = canvasNodes.value.get(id)
  if (!node) return
  clearConnectionActions()
  resetSelectedElements()
  // Inside a collapsed frame, show the frame.
  let visible = node
  while (visible.hidden) {
    const parent = visible.parentId ? canvasNodes.value.get(visible.parentId) : undefined
    if (!parent) break
    visible = parent
  }
  addSelectedNodes([visible])
  selectedId.value = id
  await nextTick()
  const shown = canvasNodes.value.get(visible.id)
  if (shown) centerCanvasOnNode(shown)
  canvas.value?.querySelector<HTMLElement>(`.vue-flow__node[data-id="${CSS.escape(visible.id)}"]`)?.focus({ preventScroll: true })
}

function boundLoop(id: string) {
  return nodes.value.find(n => controlled(n.data) && n.data.config.mode === 'pagination' && n.data.config.source === id)
}
provide(loopContext, {
  source: loop => {
    const id = steps(loop, edges.value)[0]
    const data = nodes.value.find(n => n.id === id)?.data
    if (id && data) return preset(id, data, outputPorts(typeOf(id), data.config, undefined, data.runtimePorts))
  },
  binding: id => {
    const port = boundLoop(id)?.data.config.port
    return typeof port === 'string' ? port : undefined
  },
})
watch(selectedId, id => {
  flushNote()
  if (!id) detailsOpen.value = false
})
const eventTriggerKinds = new Set(['trigger.rss', 'trigger.file', 'trigger.imap', 'trigger.kafka', 'trigger.mqtt', 'trigger.rabbitmq', 'trigger.sse'])
const selectedTriggerPanel = computed(() => {
  const kind = selected.value?.data?.type
  if (!kind || stash.value) return undefined
  if (eventTriggerKinds.has(kind)) return 'poll'
  if (kind === 'trigger.githubIssues') return kind
  if (isCallbackTrigger(typeOf(selectedId.value))) return 'callback'
  if (!readonly.value && (kind === 'trigger.webhook' || kind === 'trigger.cron')) return kind
  return undefined
})
const typeOf = (nodeId: string | null | undefined) =>
  store.resolve(nodes.value.find((n) => n.id === nodeId)?.data)
const triggerIds = computed(() => nodes.value
  .filter((node) => node.data && store.typeMap.get(node.data.type)?.trigger)
  .map((node) => node.id))
const protectedTriggerId = computed(() => triggerIds.value.length === 1 ? triggerIds.value[0] : undefined)
watch(readonly, () => {
  nodeMenu.value = undefined
  canvasMenuPoint.value = undefined
})
watch(() => nodes.value, (currentNodes) => {
  const target = nodeMenu.value
  if (target && !currentNodes.some((node) => node.id === target.id)) nodeMenu.value = undefined
})
const portRequests = new Map<string, { key: string; abort: AbortController; outputs?: string[] }>()
onUnmounted(() => portRequests.forEach(({ abort }) => abort.abort()))
watch(() => nodes.value.flatMap((node) =>
  node.data && hasRuntimePorts(typeOf(node.id))
    ? [{ id: node.id, type: node.data.type, behaviorVersion: node.data.behaviorVersion, configJson: JSON.stringify(node.data.config) }]
    : [],
), (pending) => {
  const ids = new Set(pending.map(({ id }) => id))
  for (const [id, request] of portRequests) {
    if (!ids.has(id)) {
      request.abort.abort()
      portRequests.delete(id)
    }
  }
  for (const { id, type, behaviorVersion, configJson } of pending) {
    const key = JSON.stringify([type, behaviorVersion, configJson])
    const previous = portRequests.get(id)
    if (previous?.key === key) {
      if (previous.outputs && !nodes.value.find((node) => node.id === id)?.data?.runtimePorts) {
        setRuntimePorts(id, previous.outputs)
      }
      continue
    }
    previous?.abort.abort()
    const abort = new AbortController()
    const request: { key: string; abort: AbortController; outputs?: string[] } = { key, abort }
    portRequests.set(id, request)
    void flowClient.inspectNodePorts({ type, behaviorVersion, configJson }, { signal: abort.signal }).then(({ outputs }) => {
      if (abort.signal.aborted) return
      request.outputs = outputs
      setRuntimePorts(id, outputs)
    }).catch((error: unknown) => {
      if (!abort.signal.aborted) notifyError('Could not load node ports', { error })
    })
  }
})

function setRuntimePorts(id: string, runtimePorts: string[]) {
  nodes.value = nodes.value.map((node) => node.id === id && node.data
    ? { ...node, data: { ...node.data, runtimePorts } } : node)
}

// --- dirty tracking -------------------------------------------------------
const snapshot = (graph = { nodes: nodes.value, edges: edges.value }) =>
  JSON.stringify({ name: name.value, settings: flowSettings.value, ...fromGraph(graph.nodes, graph.edges) })
const savedSnapshot = ref('')
// Imported frames can place children at different coordinates from the
// editor's automatic layout. A clean Execute must send the saved positions.
const savedPositions = new Map<string, XY>()
const savedNodeIds = computed(() => {
  const saved: unknown = savedSnapshot.value ? JSON.parse(savedSnapshot.value) : undefined
  const ids = new Set<string>()
  if (saved && typeof saved === 'object' && 'nodes' in saved && Array.isArray(saved.nodes)) {
    for (const node of saved.nodes) if (typeof node?.id === 'string') ids.add(node.id)
  }
  return ids
})
const dirty = computed(() => loaded.value && !readonly.value && snapshot() !== savedSnapshot.value)
const unsaved = computed(() => stash.value
  ? auth.editor && !packageSnapshot.value && snapshot(stash.value) !== savedSnapshot.value
  : dirty.value)
watch(snapshot, () => {
  if (loaded.value && !readonly.value && !applyingHistory.value && !dragging.value && !resizing.value && !batching.value && !noteTimer) recordHistory()
}, { flush: 'post' })

function recordHistory() {
  clearTimeout(noteTimer)
  noteTimer = undefined
  history.record(toJsonString(FlowSchema, draft()))
}

function flushNote() {
  if (noteTimer) recordHistory()
}

function bufferTextEdit() {
  clearTimeout(noteTimer)
  noteTimer = setTimeout(recordHistory, 500)
}

function editDescription(description: NodeData['description']) {
  if (readonly.value || !selected.value || paused.value?.nodeId === selected.value.id) return
  if (selected.value.data.description?.text !== description?.text) bufferTextEdit()
  else flushNote()
  updateNodePresentation({ description })
}

function editNote(id: string, config: Config, resize?: ResizeParams) {
  if (readonly.value) return
  const previous = nodes.value.find(n => n.id === id)?.data
  if (previous?.type !== 'core.note') return
  if (!resize && previous.config.text !== config.text) {
    bufferTextEdit()
  } else flushNote()
  const size = noteSize(config)
  const position = resize && { x: Math.round(resize.x), y: Math.round(resize.y) }
  nodes.value = nodes.value.map(n => n.id !== id ? n : {
    ...n, ...size, position: position ?? n.position,
    data: { ...previous, config: resize ? { ...config, ...size } : config },
  })
}

async function finishResize(id: string, params: ResizeParams) {
  // Vue Flow emits a final measured-dimensions update after resizeEnd.
  // Apply the persisted config to that result, not the preceding drag frame.
  await nextTick()
  const start = resizing.value
  resizing.value = undefined
  if (!start || (start.width === params.width && start.height === params.height && start.x === params.x && start.y === params.y)) return
  const data = nodes.value.find(n => n.id === id)?.data
  if (data?.type === LOOP) {
    const width = Math.round(params.width)
    const height = Math.round(params.height)
    nodes.value = nodes.value.map(n => n.id !== id ? n : {
      ...n, position: { x: Math.round(params.x), y: Math.round(params.y) },
      data: { ...data, config: { ...data.config, width, height } },
    })
    arrange()
    return
  }
  if (data) editNote(id, { ...data.config, width: params.width, height: params.height }, params)
}

// Selection-box drags also emit the node drag events.
function dragStop(event?: { node: Tile; nodes: Tile[] }) {
  if (!dragging.value) return
  dragging.value = false
  if (!readonly.value && event?.nodes.length === 1) moveIntoFrame(event.node.id)
  canvas.value?.focus({ preventScroll: true })
  if (!readonly.value) recordHistory()
}

// D3 ends mouse drags on mouseup. A cancelled pointer or lost window can
// otherwise leave its animation frame panning indefinitely at the last edge.
function finishCancelledDrag() {
  if (dragging.value || resizing.value) canvas.value?.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, view: window }))
  void nextTick(() => { resizing.value = undefined })
}
useEventListener(window, 'blur', finishCancelledDrag)
useEventListener(window, 'pointercancel', finishCancelledDrag)

async function restoreHistory(direction: 'undo' | 'redo') {
  if (!loaded.value || readonly.value) return
  flushNote()
  const renamed = history.idChange(direction)
  const value = history[direction]()
  if (!value) return
  applyingHistory.value = true
  const flow = fromJsonString(FlowSchema, value)
  if (renamed) {
    applyNodeId(flow, renamed)
    flowSettings.value = flow.settings ?? create(FlowSettingsSchema)
    await nextTick()
    applyingHistory.value = false
    return
  }
  applyAssistantDraft(flow)
  flowSettings.value = flow.settings ?? create(FlowSettingsSchema)
  await nextTick()
  applyingHistory.value = false
}

// --- loading & saving -----------------------------------------------------
onMounted(async () => {
  try {
    // Another session may have activated versioned nodes since the last draft.
    await store.loadNodeTypes(true)
    const { flow } = await flowClient.getFlow({ id: props.id })
    if (!flow) throw new Error('flow not found')
    packageName.value = flow.packageName
    archivedAt.value = flow.archivedAt
    packageSnapshot.value = flow.packageSnapshot
    folderId.value = flow.folderId
    if (flow.folderId) void loadFolderCatalogue().catch(() => { /* The folder trail is optional. */ })
    applySavedFlow(flow)
    // Open at the leftmost trigger, leaving room for downstream steps.
    const first = nodes.value
      .filter(node => store.typeMap.get(node.data.type)?.trigger)
      .sort((a, b) => a.position.x - b.position.x || a.position.y - b.position.y)[0]
    if (first) initialFitOptions.value = {
      ...FIT_VIEW_OPTIONS, nodes: [{ id: first.id }], padding: { left: '5%', right: '75%' },
    }
    loaded.value = true
    recordHistory()
    runInput.value = localStorage.getItem(inputKey()) ?? '{}'
    await openExecutionFromRoute()
    if (route.query.retention === '1' && !packageName.value) void openSettings(true)
    const focus = route.query.focusNode
    if (typeof focus === 'string' && nodes.value.some(node => node.id === focus)) openNodeDetails(focus)
  } catch (err) {
    loadError.value = errorMessage(err)
  }
  window.addEventListener('keydown', onKey)
  window.addEventListener('beforeunload', onUnload)
})

onUnmounted(() => {
  executionRequest?.abort()
  closeQuickAdd()
  window.removeEventListener('keydown', onKey)
  window.removeEventListener('beforeunload', onUnload)
  run.clear()
})

const hasEdits = () => unsaved.value || !!settingsDialog.value?.dirty
function confirmLeave() {
  return !hasEdits() || window.confirm('Discard unsaved changes?')
}

async function confirmRouteLeave() {
  if (settingsDialog.value?.busy) return false
  if (!settingsDialog.value?.dirty) return confirmLeave()
  return confirm({
    title: 'Discard changes?',
    message: `Your changes to the flow settings${unsaved.value ? ' and the canvas' : ''} will be lost.`,
    confirmLabel: 'Discard',
  })
}

onBeforeRouteLeave(confirmRouteLeave)
onBeforeRouteUpdate((to, from) => to.params.id === from.params.id || confirmRouteLeave())
auth.registerTenantLeave(hasEdits, confirmLeave)

function onUnload(e: BeforeUnloadEvent) {
  if (hasEdits() && !auth.tenantNavigationApproved) e.preventDefault()
}

function onKey(e: KeyboardEvent) {
  if (resizing.value) return
  if (dragging.value && e.key === 'Escape') finishCancelledDrag()
  if (e.defaultPrevented || auth.tenantContextStale || nodeMenu.value || canvasMenuPoint.value || quickAdd.value) return
  const inField = e.target instanceof Element && !!e.target.closest('input, textarea, select, [contenteditable], [role="dialog"], [role="menu"]')
  if (e.target instanceof Element && e.target.closest('[data-quick-menu]')) return
  if (moreOpen.value) {
    if (e.metaKey || e.ctrlKey) e.preventDefault()
    return
  }
  if (showSettings.value) {
    if (!(e.metaKey || e.ctrlKey) || e.key.toLowerCase() !== 's') return
    e.preventDefault()
    // Variables and confirmations open on top and save on their own.
    const above = e.target instanceof Element && e.target.closest('[role="dialog"]:not([data-flow-settings]), [role="alertdialog"]')
    if (!above) settingsDialog.value?.shortcut()
    return
  }
  if (!(e.metaKey || e.ctrlKey)) {
    if (inField || readonly.value || e.altKey) return
    if (e.key === '/') {
      e.preventDefault()
      void palette.value?.focusSearch()
    } else if (e.key === 'Tab' && !e.shiftKey && loaded.value && isCanvasFocus(e.target)) {
      e.preventDefault()
      openQuickAddFromKeyboard()
    }
    return
  }
  if (e.key.toLowerCase() === 'b' && !inField && !readonly.value) {
    e.preventDefault()
    palette.value?.toggle()
  } else if (e.key === 's') {
    e.preventDefault()
    void save()
  } else if (e.key === 'Enter') {
    e.preventDefault()
    void executeFlow()
  } else if (e.shiftKey && e.key.toLowerCase() === 'f' && !inField && loaded.value) {
    e.preventDefault()
    openCanvasSearch()
  } else if (!readonly.value && !(e.target instanceof Element && e.target.closest('input, textarea, [contenteditable]'))) {
    switch (e.key.toLowerCase()) {
      case 'z':
      case 'y':
        e.preventDefault()
        void restoreHistory(e.shiftKey || e.key.toLowerCase() === 'y' ? 'redo' : 'undo')
        break
      case 'c':
        if (window.getSelection()?.isCollapsed === false) break
        if (selectedId.value || nodes.value.some((node) => node.selected)) {
          e.preventDefault()
          void copySelection()
        }
        break
      case 'v':
        e.preventDefault()
        void pasteSelection()
        break
      case 'd':
        e.preventDefault()
        duplicateSelection()
        break
    }
  }
}

function draft() {
  return create(FlowSchema, {
    id: props.id,
    name: name.value,
    enabled: enabled.value,
    settings: executionZone.value ? create(FlowSettingsSchema, { ...flowSettings.value, timezone: executionZone.value }) : flowSettings.value,
    ...fromGraph(nodes.value, edges.value),
  })
}

function openAssistant(entry: AssistantEntry) {
  if (!assistantAvailable.value) return
  assistantEntry.value = entry
  assistantOpen.value = true
}

provide(editorAssistant, computed(() => assistantAvailable.value ? openAssistant : undefined))
provide(expressionDraft, computed(() => assistantAvailable.value && !readonly.value ? draft : undefined))

// --- node ID ----------------------------------------------------------------
const renamingId = ref<string>()
const renamingNode = computed(() => nodes.value.some(node => node.id === renamingId.value) ? renamingId.value : undefined)
watch(renamingNode, (id) => { if (!id) renamingId.value = undefined })
const idProblem = computed(() => runBusy.value || paused.value ? 'Wait until the run ends to change the ID.' : undefined)
const renameDraft = computed(draft)
const renameRevision = computed(() => JSON.stringify([
  renameDraft.value.nodes.map(node => [node.id, node.type, node.name, node.configJson]),
  renameDraft.value.edges.map(edge => [edge.from, edge.fromPort, edge.to, edge.toPort]),
]))
/** Panel keys that follow renamed nodes, so their details stay mounted. */
const panelIds = shallowRef(new Map<string, string>())
const panelId = (id: string) => panelIds.value.get(id) ?? id

/** Show a draft in which one node has a new ID, and move editor state to that ID. */
function applyNodeId(result: Flow, { from, to }: IdChange) {
  clearConnectionActions()
  nodeMenu.value = undefined
  const previous = new Map(nodes.value.map(node => [node.id === from ? to : node.id, node]))
  const ids = new Map(panelIds.value)
  // A new node can take the old ID. It must not share this node's panel.
  panelIds.value = ids.set(to, panelId(from)).set(from, crypto.randomUUID())
  const graph = toGraph(result)
  name.value = result.name
  nodes.value = graph.nodes.map((node) => {
    const old = previous.get(node.id)
    if (!node.data || !old) return node
    return { ...node, selected: old.selected, data: { ...node.data, runtimePorts: old.data.runtimePorts } }
  })
  edges.value = graph.edges
  selectedEdgeId.value = undefined
  if (selectedId.value === from) selectedId.value = to
  if (inputTrigger.value === from) inputTrigger.value = to
  if (breakpoints.value.has(from)) {
    breakpoints.value = new Set([...breakpoints.value].map(id => id === from ? to : id))
  }
}

function changeNodeId(result: Flow, to: string) {
  const from = renamingNode.value
  if (!from || readonly.value || idProblem.value) return
  flushNote()
  // Keep the name and settings of the open draft; only nodes and edges were reviewed.
  applyNodeId(create(FlowSchema, { ...draft(), nodes: result.nodes, edges: result.edges }), { from, to })
  history.record(toJsonString(FlowSchema, draft()), { from, to })
  renamingId.value = undefined
}

function applyAssistantDraft(result: Flow) {
  if (readonly.value || result.id !== props.id) return false
  const graph = toGraph(result)
  clearConnectionActions()
  nodeMenu.value = undefined
  name.value = result.name
  ;({ nodes: nodes.value, edges: edges.value } = graph)
  if (!nodes.value.some((node) => node.id === selectedId.value)) selectedId.value = undefined
  void nextTick(() => fitView(FIT_VIEW_OPTIONS))
  return true
}

function wrapSelection(nodeId?: string) {
  const type = store.typeMap.get(LOOP)
  if (readonly.value || !type) return
  const ids = new Set(nodeId ? [nodeId] : nodes.value.filter(n => n.selected).map(n => n.id))
  if ([...ids].some(id => kindOf(id) === CACHE || kindOf(canvasNodes.value.get(id)?.parentId ?? '') === CACHE))
    return toast.info('Unwrap Cache before moving its steps into a loop.')
  if ([...ids].map(boundLoop).some(owner => owner && !ids.has(owner.id))) {
    toast.info('Keep the pagination source first in its loop. Switch to For each before wrapping it.')
    return
  }
  try {
    const graph = wrapLoop(draft(), ids, type)
    if (applyAssistantDraft(graph)) showDetails(graph.nodes[0].id)
  } catch (error) {
    toast.error(errorMessage(error))
  }
}

const clearingCache = ref(false)
function canClearCache(id: string) {
  return !readonly.value && !packageName.value && kindOf(id) === CACHE
    && draftVersion.value > 0n && savedNodeIds.value.has(id)
}

async function clearCache(nodeId: string) {
  if (!canClearCache(nodeId) || clearingCache.value) return
  const flowId = props.id
  const version = draftVersion.value
  clearingCache.value = true
  try {
    const { flow, publishedCacheNodes } = await flowClient.getFlow({ id: flowId })
    if (flowId !== props.id || !canClearCache(nodeId)) return
    const node = flow?.nodes.find(n => n.id === nodeId && n.type === CACHE)
    if (!node || !flow) throw Error('Saved Cache changed. Reload the flow.')
    const live = flow.publishedVersion === flow.draftVersion
    if (live) {
      if (!publishedCacheNodes.includes(nodeId)) throw Error('Published Cache unavailable. Reload the flow.')
      if (!await confirm({ title: 'Clear cache?',
        message: `Clear live and manual results for “${node.name || nodeId}” in “${flow.name}” v${flow.publishedVersion}? The next run will execute the enclosed steps, including any writes.`,
        confirmLabel: 'Clear cache', destructive: true })) return
    } else if (flow.draftVersion !== version) {
      throw Error('Saved Cache changed. Reload the flow.')
    }
    if (flowId !== props.id || !canClearCache(nodeId)) return
    const result = await flowClient.clearNodeCache(live
      ? { flowId, nodeId, expectedPublishedVersion: flow.publishedVersion }
      : { flowId, nodeId, expectedDraftVersion: version })
    const count = result.deletedEntries
    toast.success(`Cleared ${count} ${live ? '' : 'manual '}cache ${count === 1n ? 'entry' : 'entries'}.`)
  } catch (error) {
    toast.error(errorMessage(error))
  } finally {
    clearingCache.value = false
  }
}

function wrapInCache(id?: string) {
  if (readonly.value || runBusy.value || packageName.value || !store.typeMap.has(CACHE)) return
  const before = draft()
  try {
    const selection = nodes.value.filter(n => n.selected)
    const ids = new Set(id && !selection.some(n => n.id === id) ? [id] : selection.map(n => n.id))
    for (const step of nodes.value.filter(n => ids.has(n.id))) {
      if (!cacheStep(typeOf(step.id), step.data.config, step.data.runtimePorts))
        return toast.error(`Keep “${step.data.name || step.id}” outside Cache. Choose processing steps with a main input and output.`)
    }
    const { graph, frame } = wrapCache(before, ids)
    if (applyAssistantDraft(graph)) showDetails(frame)
  } catch (error) {
    toast.error(errorMessage(error))
  }
}

function groupSelection() {
  const group = store.typeMap.get(GROUP)
  const selection = nodes.value.filter(n => n.selected && !n.parentId && n.data.type !== GROUP)
  if (!selection.length || !group || readonly.value) return
  const id = nextNodeId(GROUP, nodes.value.map(n => n.id))
  const position = { x: Math.min(...selection.map(n => n.position.x)) - 40, y: Math.min(...selection.map(n => n.position.y)) - 72 }
  nodes.value = [{ id, type: NODE_COMPONENT, position, selected: true, data: {
    type: GROUP, behaviorVersion: group.behaviorVersion, disabled: false, config: { members: selection.map(n => n.id) },
  } }, ...nodes.value.map(n => ({ ...n, selected: false }))]
  showDetails(id)
}

function toggleFrame(id: string) {
  nodes.value = nodes.value.map(n => n.id === id ? { ...n, data: {
    ...n.data, config: { ...n.data.config, collapsed: !n.data.config.collapsed },
  } } : n)
}

async function unwrap(id: string) {
  if (readonly.value) return
  const frame = canvasNodes.value.get(id)
  if (frame?.data.type === CACHE) {
    const graph = draft()
    const before = toJsonString(FlowSchema, graph)
    try {
      checkCacheReferences(graph, id, 'unwrapping')
    } catch (error) {
      return toast.error(errorMessage(error))
    }
    if (edges.value.some(e => e.source === id && e.sourceHandle === 'error'))
      return toast.error('Remove error connections to Cache before unwrapping.')
    if (frame.data.disabled && !lookupMode(frame.data.config) && steps(id, edges.value).length)
      return toast.info('Enable Cache before unwrapping. Otherwise the enclosed actions could run unexpectedly.')
    if (!await confirm({
      title: 'Unwrap Cache?',
      message: lookupMode(frame.data.config)
        ? `HTTP Request will return the response directly for every item. For example, $json.${frame.data.config.resultField ?? 'result'}.price becomes $json.price. Review downstream expressions.`
        : 'Return the steps to the main path. Each run will execute them without reusing stored output.',
      confirmLabel: 'Unwrap Cache',
    })) return
    if (readonly.value || before !== toJsonString(FlowSchema, draft())) return
  }
  if (frame && controlled(frame.data)) return toast.info('Switch to For each before unwrapping this loop.')
  if (canvasNodes.value.get(id)?.data.type === GROUP) {
    const byId = canvasNodes.value
    nodes.value = nodes.value.filter(n => n.id !== id).map(n => n.parentId === id
      ? { ...n, parentId: undefined, position: absolute(n, byId) }
      : n)
    arrange()
    if (selectedId.value === id) selectedId.value = undefined
    return
  }
  const chain = steps(id, edges.value)
  const incoming = edges.value.filter(e => e.target === id)
  const outgoing = edges.value.filter(e => e.source === id && e.sourceHandle === 'main')
  const last = chain.at(-1)
  const next = edges.value.filter(e => e.source !== id && e.target !== id)
  if (chain.length && last) {
    for (const e of incoming) next.push(graphEdge(e.source, e.sourceHandle, chain[0], 'main'))
    for (const e of outgoing) next.push(graphEdge(last, 'main', e.target, e.targetHandle))
  } else {
    for (const a of incoming) for (const b of outgoing) next.push(graphEdge(a.source, a.sourceHandle, b.target, b.targetHandle))
  }
  const graph = draft()
  if (frame?.data.type === CACHE && lookupMode(frame.data.config)) {
    const body = graph.nodes.find(n => n.id === chain[0])
    if (body) {
      body.settings = frame.data.settings
      body.disabled = frame.data.disabled
    }
  }
  graph.nodes = graph.nodes.filter(n => n.id !== id)
  graph.edges = fromGraph([], next.filter(edge => linkAllowed(edge, kindOf))).edges
  applyAssistantDraft(graph)
}

function frameAt(position: XY, exclude = new Set<string>()) {
  const byId = new Map(nodes.value.map(n => [n.id, n]))
  return [...nodes.value].reverse().find(n => {
    if (exclude.has(n.id) || n.hidden || n.data.config.collapsed || (n.data.type !== GROUP && !ownsBody(n.data.type))) return false
    const { x, y } = absolute(n, byId)
    return position.x >= x && position.x <= x + (n.width ?? 0) && position.y >= y && position.y <= y + (n.height ?? 0)
  })
}

function moveIntoFrame(id: string) {
  const byId = new Map(nodes.value.map(n => [n.id, n]))
  const node = byId.get(id)
  if (!node || node.data.type === GROUP) return
  const point = absolute(node, byId)
  const target = frameAt({ x: point.x + 45, y: point.y + 40 }, descendants(nodes.value, new Set([id])))
  const previous = node.parentId && byId.get(node.parentId)
  if ((previous && previous.data.type === CACHE) || (node.data.type === CACHE && target?.data.type === LOOP)
    || (target?.data.type === CACHE && (previous || lookupMode(target.data.config)
      || !cacheStep(typeOf(id), node.data.config, node.data.runtimePorts) || node.data.pinData))) {
    arrange()
    return
  }
  if (target?.id === node.parentId) {
    if (target) arrange()
    return
  }
  if (boundLoop(id)) {
    toast.info('Switch to For each before moving the pagination source out of its loop.')
    arrange()
    return
  }
  if (target?.data.type === LOOP && (typeOf(id)?.trigger || node.data.type === 'core.note'
    || !inputPorts(typeOf(id), node.data.config).includes('main') || !outputPorts(typeOf(id), node.data.config, undefined, node.data.runtimePorts).includes('main'))) {
    toast.error(rowExistsBranches(node.data.type, node.data.config) ? existsLoopHint(node.data.type) : 'Choose a step with a main input and output.')
    arrange()
    return
  }
  if (linkRole(node.data.type) && (target?.data.type === LOOP || kindOf(node.parentId ?? '') === LOOP)) {
    toast.info('Select both ends of the link and choose Wrap in loop, or convert a wire inside the loop.')
    arrange()
    return
  }
  const next = edges.value.filter(e => e.source !== id || e.sourceHandle === 'body')
  const incoming = edges.value.filter(e => e.target === id)
  const outgoing = edges.value.filter(e => e.source === id && e.sourceHandle !== 'body')
  if (target?.data.type === CACHE || target?.data.type === LOOP || (previous && previous.data.type === LOOP)) {
    if (incoming.length > 1 || outgoing.length > 1 || outgoing.some(e => e.sourceHandle !== 'main')) {
      toast.error('Detach branches before moving this step into a frame.')
      arrange()
      return
    }
    edges.value = next.filter(e => e.target !== id)
    for (const a of incoming) for (const b of outgoing) edges.value.push(graphEdge(a.source, a.sourceHandle, b.target, b.targetHandle))
    if (target && ownsBody(target.data.type)) {
      const last = steps(target.id, edges.value).at(-1)
      edges.value.push(graphEdge(last ?? target.id, last ? 'main' : 'body', id, 'main'))
    }
  }
  nodes.value = nodes.value.map(n => {
    if (n.data.type !== GROUP || (n.id !== node.parentId && n.id !== target?.id)) return n
    const ids = members(n).filter(key => key !== id)
    if (target?.id === n.id) ids.push(id)
    return { ...n, data: { ...n.data, config: { ...n.data.config, members: ids } } }
  })
  arrange()
}

function addInside(id: string, anchor: HTMLElement) {
  if (isLookupFrame(id)) {
    if (readonly.value || steps(id, edges.value).length) return
    const body = nextNodeId('core.http', nodes.value.map(n => n.id))
    nodes.value = [...nodes.value, { id: body, type: NODE_COMPONENT, position: { x: 0, y: 0 }, data: {
      type: 'core.http', behaviorVersion: 2, disabled: false, config: { method: 'GET', responseFormat: 'json' },
    } }]
    edges.value = [...edges.value, graphEdge(id, 'body', body, 'main')]
    arrange()
    showDetails(body)
    return
  }
  const last = steps(id, edges.value).at(-1)
  openQuickAddBeside(last ?? id, last ? 'main' : 'body', anchor)
}

const extracting = ref(false)
function useInlineLoop() {
  const loop = store.typeMap.get(LOOP)
  const current = selected.value
  if (!loop || readonly.value || !current || current.data.type !== executeKind || current.data.config.flowId) return
  const { batchSize, batchFailure } = current.data.config
  nodes.value = nodes.value.map(n => n.id === current.id ? { ...n, data: {
    ...n.data, type: LOOP, behaviorVersion: loop.behaviorVersion,
    config: { batchSize: batchSize ?? 1, batchFailure: batchFailure ?? 'stop' },
  } } : n)
}

async function inlineCall(nodeId: string) {
  const target = canvasNodes.value.get(nodeId)?.data.config.flowId
  const loop = store.typeMap.get(LOOP)
  if (!loop || readonly.value || typeof target !== 'string' || runBusy.value) return
  const original = snapshot()
  const parent = draft()
  try {
    const { flow } = await flowClient.getFlow({ id: target })
    if (!flow) throw new Error('Could not load the saved sub-flow.')
    const result = inlineSubflow(parent, nodeId, flow, loop)
    if (await confirm({
      title: 'Copy steps into this flow?',
      message: `Copy the current draft of “${flow.name}”. The steps will use the parent environment and time zone (${timezone.value.effective}) and return processed items instead of a call summary. New loops start at one item per batch unless a batch size is already configured.`,
      confirmLabel: 'Inline steps',
    }) && original === snapshot()) applyAssistantDraft(result)
  } catch (error) {
    toast.error(errorMessage(error))
  }
}

type Extraction = { kind: 'step'; id: string } | { kind: 'body'; id: string } | { kind: 'batch' }
const extractionBlocked = computed(() => !canWrite.value || !!packageName.value || runBusy.value
  || !!paused.value || saving.value || archivingFlow.value)
function canExtractStep(id: string) {
  const node = canvasNodes.value.get(id)
  return !packageName.value && !!node && !node.parentId && !node.data.disabled && isProcessingStep(store.resolve(node.data))
}
const singleStep = computed(() => {
  const selection = nodes.value.filter(n => n.selected)
  const step = selection[0]
  return selection.length === 1 && step && canExtractStep(step.id) ? step.id : undefined
})
const extractionNameId = useId()
const reviewStep = ref<{
  step: string; name: string; folder: string; zone: string; pinned: boolean
  resolve: (name?: string) => void
}>()
function finishReview(name?: string) {
  reviewStep.value?.resolve(name)
  reviewStep.value = undefined
}
onUnmounted(() => {
  extracting.value = false
  finishReview()
})

async function extractSelection(action: Extraction) {
  const trigger = store.typeMap.get('trigger.subflow')
  const execute = store.typeMap.get(executeKind)
  if (!trigger || !execute || extracting.value || extractionBlocked.value) return
  flushNote()
  const parent = draft()
  const original = snapshot()
  const version = draftVersion.value
  const folder = folderId.value
  const zone = timezone.value
  const unchanged = () => extracting.value && route.params.id === parent.id && props.id === parent.id && !extractionBlocked.value
    && version === draftVersion.value && folder === folderId.value && zone.effective === timezone.value.effective
    && original === snapshot()
  extracting.value = true
  let childId: string | undefined
  try {
    let plan: ReturnType<typeof extractLoop>
    if (action.kind === 'step') {
      const type = typeOf(action.id)
      const node = parent.nodes.find(n => n.id === action.id)
      if (!type || !node || !canExtractStep(action.id)) return
      const ports = hasRuntimePorts(type) ? (await flowClient.inspectNodePorts({
        type: node.type, behaviorVersion: node.behaviorVersion, configJson: node.configJson,
      })).outputs : undefined
      const step = extractStep(parent, action.id, type, trigger, execute, ports)
      if (!unchanged()) throw new Error('The parent changed. Review the step again.')
      const name = await new Promise<string | undefined>(resolve => {
        reviewStep.value = {
          step: step.steps, name: step.child.name, pinned: step.pinned, zone: zone.effective,
          folder: folder ? folderPath(folders.value.find(f => f.id === folder)?.path ?? []) || 'Same folder as parent' : 'Unfiled',
          resolve,
        }
      })
      if (!name?.trim()) return
      step.child.name = name.trim()
      plan = step
    } else {
      if (action.kind === 'body') {
        const owned = descendants(nodes.value, new Set([action.id]))
        owned.delete(action.id)
        plan = extractBody(parent, action.id, owned, trigger, execute)
      } else {
        const ids = new Set(nodes.value.filter(n => n.selected).map(n => n.id))
        plan = extractLoop(parent, ids, trigger, execute)
      }
      const body = action.kind === 'body'
      if (!await confirm({
        title: body ? 'Extract reusable sub-flow?' : 'Extract as batch loop?',
        message: `Save and publish “${plan.child.name}” with ${plan.steps}. ${zone.source}: ${zone.effective}. ${body ? 'The loop will call this flow once per batch.' : 'The next step receives one summary.'} Undo restores the parent draft but keeps the child.`,
        confirmLabel: body ? 'Publish and replace steps' : 'Publish child and create loop',
      })) return
    }
    if (!unchanged()) throw new Error('The parent changed. Review the selection again.')
    const { flow, warnings } = await flowClient.saveFlow({ flow: plan.child, folderId: folder, supportsNodeDescriptions: true })
    if (!flow) throw new Error('Child draft was not saved.')
    childId = flow.id
    if (warnings.length || !unchanged()) throw new Error(warnings[0] ?? 'Review the child draft before publishing.')
    const { flow: published } = await versionClient.publishFlow({
      flowId: flow.id, expectedDraftVersion: flow.draftVersion, expectedPublishedVersion: flow.publishedVersion,
      expectedTimezone: zone.effective,
    })
    if (!published?.publishedVersion || !unchanged()) throw new Error('Publication or parent draft changed. Review the saved child.')
    const result = plan.replace(flow.id)
    const inspection = await flowClient.inspectNodeConfigs({ nodes: result.nodes.filter(n => n.id === plan.loopId) })
    if (inspection.warnings[plan.loopId]) throw new Error(inspection.warnings[plan.loopId])
    if (!unchanged() || !applyAssistantDraft(result)) throw new Error('Parent draft changed during extraction.')
    if (action.kind === 'step') {
      nodes.value = nodes.value.map(n => ({ ...n, selected: n.id === plan.loopId }))
      selectedEdgeId.value = undefined
      if (breakpoints.value.has(action.id)) toggleBreakpoint(action.id)
    }
    showDetails(plan.loopId)
  } catch (error) {
    const id = childId
    toast.error(errorMessage(error), id ? {
      action: { label: 'Open child', onClick: () => { void router.push({ name: 'flow', params: { id } }) } },
    } : {})
  } finally {
    extracting.value = false
  }
}

function selectedGraph(nodeId?: string) {
  if (nodeId) return copyGraph(draft(), descendants(nodes.value, new Set([nodeId])))
  const ids = new Set(nodes.value.filter((node) => node.selected).map((node) => node.id))
  if (!ids.size && selectedId.value) ids.add(selectedId.value)
  return copyGraph(draft(), descendants(nodes.value, ids))
}

async function copySelection(nodeId?: string) {
  if (readonly.value) return
  const graph = selectedGraph(nodeId)
  if (!graph.nodes.length) return
  try {
    await navigator.clipboard.writeText(toJsonString(FlowSchema, create(FlowSchema, graph)))
    toast.success('Nodes copied')
  } catch {
    notifyError('Could not copy nodes', { message: 'Check whether this browser allows clipboard access.' })
  }
}

function appendGraph(graph: Pick<Flow, 'nodes' | 'edges'>) {
  if (readonly.value || !graph.nodes.length) return
  if (graph.nodes.length > 200) throw new Error('Paste supports up to 200 nodes')
  const copy = toGraph(duplicateGraph(graph, nodes.value.map((node) => node.id)))
  nodes.value = [...nodes.value.map((node) => ({ ...node, selected: false })), ...copy.nodes.map((node) => ({ ...node, selected: true }))]
  edges.value = [...edges.value, ...copy.edges]
  selectedId.value = copy.nodes[0]?.id
}

async function pasteSelection() {
  let text: string
  try {
    text = await navigator.clipboard.readText()
  } catch {
    notifyError('Could not paste nodes', { message: 'Check whether this browser allows clipboard access.' })
    return
  }
  if (text.length > 2 * 1024 * 1024 || !text.trim()) {
    notifyError('Could not paste nodes', { message: 'Copy a Wormation node selection of up to 2 MiB and try again.' })
    return
  }
  try {
    appendGraph(resetPreviewPolicy(fromJsonString(FlowSchema, text)))
  } catch {
    notifyError('Could not paste nodes', { message: 'Copy a valid Wormation selection of up to 200 nodes and try again.' })
  }
}

function duplicateSelection(nodeId?: string) {
  appendGraph(selectedGraph(nodeId))
}

const canAlign = computed(() => loaded.value && !readonly.value &&
  nodes.value.filter(node => node.data?.type !== 'core.note').length >= 2)

function alignNodes(axis: LayoutAxis) {
  if (!canAlign.value) return
  const aligned = new Map(layoutGraph(draft(), axis, id => getInternalNode(id)?.measured).map(n => [n.id, n]))
  let changed = false
  const next = nodes.value.map(node => {
    const target = aligned.get(node.id)
    if (!target || node.parentId || target.type === GROUP || target.type === 'core.note' ||
      (target.x === node.position.x && target.y === node.position.y)) return node
    changed = true
    return { ...node, position: { x: target.x, y: target.y } }
  })
  if (!changed) return
  nodes.value = next
  void nextTick(() => fitView(FIT_VIEW_OPTIONS))
}

function openCanvasSearch() {
  canvasSearch.value = ''
  showSearch.value = true
}

type CanvasAction = { label: string; invoke: () => void }

function nodeCenter(node: Node<NodeData>) {
  const measured = getInternalNode(node.id)?.measured
  const { x, y } = absolute(node, canvasNodes.value)
  return {
    x: x + (measured?.width ?? 0) / 2,
    y: y + (measured?.height ?? 0) / 2,
  }
}

const canvasResults = computed(() => {
  const query = canvasSearch.value.toLowerCase()
  const actions: CanvasAction[] = [
    { label: minimap.value ? 'Hide minimap' : 'Show minimap', invoke: () => { minimap.value = !minimap.value } },
  ]
  if (!readonly.value) {
    if (canAlign.value) {
      for (const { label, axis } of layouts) {
        actions.push({ label: `Align nodes: ${label}`, invoke: () => alignNodes(axis) })
      }
    }
    actions.push(
      { label: 'Copy selected nodes', invoke: () => void copySelection() },
      { label: 'Paste nodes', invoke: () => void pasteSelection() },
      { label: 'Duplicate selected nodes', invoke: duplicateSelection },
    )
    if (history.canUndo) actions.push({ label: 'Undo', invoke: () => void restoreHistory('undo') })
    if (history.canRedo) actions.push({ label: 'Redo', invoke: () => void restoreHistory('redo') })
  }
  const matches = nodes.value.map((node) => ({
    label: `${node.data?.name || typeOf(node.id)?.displayName || 'Node'} (${node.id})`,
    invoke: () => {
      openNodeDetails(node.id)
      const { x, y } = nodeCenter(node)
      void setCenter(x, y)
    },
  }))
  return [...actions, ...matches].filter(({ label }) => label.toLowerCase().includes(query)).slice(0, 40)
})

const configFailure = ref<{ id: string; config: string; message: string }>()
function save() {
  flushNote()
  if (!archivingFlow.value) return sync.save()
}

function validateDraft(automatic: boolean) {
  configFailure.value = undefined
  const missingTarget = nodes.value.find(({ data }) => data?.type === executeKind
    && !data.disabled && data.config.mode === 'batches' && !data.config.flowId)
  if (missingTarget) {
    const message = `Loop over items (${missingTarget.id}): select a sub-flow before saving.`
    if (!automatic) {
      showDetails(missingTarget.id)
      toast.error(message)
    }
    return message
  }
  const [link] = unpaired.value
  if (link) {
    const [id, problem] = link
    if (!automatic) {
      showDetails(id)
      toast.error(problem)
    }
    return problem
  }
}

function showConfigFailure(err: unknown) {
  const message = errorMessage(err)
  const invalid = nodes.value.find(n =>
    (n.data?.type === 'trigger.cron' && message.includes(`trigger \`${n.id}\`:`))
    || (n.data?.type === 'core.screenText' && message.includes(`node \`${n.id}\`:`)))
  if (!invalid) return false
  configFailure.value = { id: invalid.id, config: JSON.stringify(invalid.data?.config), message }
  showDetails(invalid.id)
  return true
}

function saveFailure(err: unknown) {
  showConfigFailure(err)
  notifyError('Could not save the flow', {
    error: err, validationHint: 'Check the flow settings and the node configuration mentioned above.',
  })
}

function updateVersionState(flow: Flow) {
  savedPositions.clear()
  if (flow.nodes.some(n => n.type === CACHE)) {
    for (const { id, x, y } of flow.nodes) savedPositions.set(id, { x, y })
  }
  enabled.value = flow.enabled
  draftVersion.value = flow.draftVersion
  publishedVersion.value = flow.publishedVersion
}

function applySavedFlow(flow: Flow) {
  if (quickAdd.value?.placement === 'replace') toast.info('The draft changed. Choose a replacement again.')
  clearConnectionActions()
  nodeMenu.value = undefined
  updateVersionState(flow)
  icon.value = flow.icon
  name.value = flow.name
  flowSettings.value = flow.settings ?? create(FlowSettingsSchema)
  ;({ nodes: nodes.value, edges: edges.value } = toGraph(flow))
  selectedId.value = undefined
  savedSnapshot.value = snapshot()
}

function openVersions(mode: 'history' | 'publish') {
  versionMode.value = mode
  showVersions.value = true
}

async function setActive(active: boolean) {
  activating.value = true
  try {
    const { flow } = await versionClient.setFlowActive({
      flowId: props.id, enabled: active, expectedPublishedVersion: publishedVersion.value,
    })
    if (flow) {
      // Activation does not replace the editor's draft or its concurrency check.
      enabled.value = flow.enabled
      publishedVersion.value = flow.publishedVersion
    }
  } catch (error) {
    notifyError('Could not change flow activation', { error })
  } finally {
    activating.value = false
  }
}

// --- editing ----------------------------------------------------------------
/** Adds a node at `position` or beside the selection, and connects it to the selected node. */
function addNode(type: string, position?: XY) {
  if (readonly.value) return
  const from = position ? undefined : selected.value
  const fromPort = from?.data && from.data.type !== LINK_OUT
    ? outputPorts(typeOf(from.id), from.data.config, from.data.settings, from.data.runtimePorts)[0]
    : undefined
  const pos = position ?? (from ? freeSpot(from.position.x + 280, from.position.y) : screenToFlowPosition(canvasCenter()))
  return insertNode(type, pos, from && fromPort ? { nodeId: from.id, port: fromPort, side: 'source' } : undefined)
}

function canvasCenter() {
  const rect = canvas.value?.getBoundingClientRect()
  return rect
    ? { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 }
    : { x: window.innerWidth / 2, y: window.innerHeight / 2 }
}

/**
 * Single path for every way of adding a node: creates it, optionally connects it to `link`,
 * selects it, and records the whole change as one undoable edit.
 */
async function insertNode(type: string, position: XY, link?: QuickAddLink) {
  if (readonly.value) return
  const nodeType = store.typeMap.get(type)
  const config = defaultConfig(nodeType)
  if (type === 'core.note') config.width = NOTE_INITIAL_WIDTH
  const id = nextNodeId(type, nodes.value.map((n) => n.id))
  const connection = link ? quickAddConnection(nodeType, config, id, link) : undefined
  const owner = link && (link.port === 'body' ? link.nodeId : loopOwner(link.nodeId))
  if (owner && ((kindOf(owner) === CACHE && (isLookupFrame(owner) || !cacheStep(nodeType, config)))
    || type === CACHE)) {
    toast.info('Choose a processing step with a main input and output for this frame.')
    return
  }
  if (link?.side === 'source' && (link.port === 'body' || loopOwner(link.nodeId))
    && (connection?.targetHandle !== 'main' || !outputPorts(nodeType, config).includes('main'))) {
    toast.error('Choose a step with a main input and output.')
    return
  }
  batching.value = true
  try {
    nodes.value = [...nodes.value, { id, type: NODE_COMPONENT, position, ...(type === 'core.note' ? noteSize(config) : {}), data: { type, behaviorVersion: nodeType?.behaviorVersion, config, disabled: false } }]
    showDetails(id)
    if (connection) {
      // The edge waits a tick until Vue Flow knows the new node.
      await nextTick()
      connect(connection)
    }
    await nextTick()
  } finally {
    batching.value = false
  }
  recordHistory()
  rememberNodeType(type)
}

/** First position at (x, y), below or above it, that no node occupies. */
function freeSpot(x: number, y: number) {
  const taken = (ty: number) =>
    nodes.value.some((n) => Math.abs(n.position.x - x) < 200 && Math.abs(n.position.y - ty) < 90)
  for (let i = 0; i < 20; i++) {
    const ty = y + (i % 2 === 0 ? 1 : -1) * Math.ceil(i / 2) * 110
    if (!taken(ty)) return { x, y: ty }
  }
  return { x, y }
}

// --- palette drop and quick add -------------------------------------------
const dropPreview = ref<XY>()
let lastPointer: XY | undefined

function onDragOver(event: DragEvent) {
  if (readonly.value || !event.dataTransfer?.types.includes(DRAG_TYPE)) return
  event.preventDefault()
  event.dataTransfer.dropEffect = 'move'
  const rect = canvas.value?.getBoundingClientRect()
  if (rect) dropPreview.value = { x: event.clientX - rect.left, y: event.clientY - rect.top }
}

function onDragLeave(event: DragEvent) {
  if (!(event.relatedTarget instanceof Node && canvas.value?.contains(event.relatedTarget))) dropPreview.value = undefined
}

function onDrop(event: DragEvent) {
  dropPreview.value = undefined
  const type = event.dataTransfer?.getData(DRAG_TYPE)
  if (!type) return
  const position = screenToFlowPosition({ x: event.clientX, y: event.clientY })
  const frame = frameAt(position)
  if (frame && ownsBody(frame.data.type) && !store.typeMap.get(type)?.trigger && type !== GROUP && type !== 'core.note') {
    const last = steps(frame.id, edges.value).at(-1)
    void insertNode(type, position, { nodeId: last ?? frame.id, port: last ? 'main' : 'body', side: 'source' })
    return
  }
  if (frame?.data.type === GROUP && type !== GROUP) {
    const id = nextNodeId(type, nodes.value.map(n => n.id))
    void insertNode(type, position).then(() => moveIntoFrame(id))
    return
  }
  const isNote = type === 'core.note'
  void addNode(type, {
    x: position.x - (isNote ? NOTE_INITIAL_WIDTH / 2 : 54),
    y: position.y - 44,
  })
}

type ConnectorQuickAdd = {
  /** Screen position of the popup. */
  anchor: XY
  link?: QuickAddLink
  need?: PortNeed
  /** `point`: place the node at the anchor; `beside`: right of the linked node. */
  placement: 'point' | 'beside'
  /** Pending connection line in screen coordinates while the popup is open. */
  line?: { from: XY; to: XY; side: QuickAddLink['side'] }
}
type EdgeQuickAdd = {
  placement: 'edge'
  need: 'both'
  edge: Edge<EdgeData>
  anchor: XY
  position: XY
  button: HTMLButtonElement
  inspection?: AbortController
}
type ReplaceQuickAdd = {
  placement: 'replace'
  id: string
  anchor: XY
  snapshot: string
  inspection?: AbortController
}
const quickAdd = shallowRef<ConnectorQuickAdd | EdgeQuickAdd | ReplaceQuickAdd>()
const quickTypes = computed(() => {
  const state = quickAdd.value
  if (!state) return store.nodeTypes
  if (state.placement !== 'replace') {
    const owner = state.placement === 'edge' ? loopOwner(state.edge.target)
      : state.link?.port === 'body' ? state.link.nodeId : state.link && loopOwner(state.link.nodeId)
    if (owner && kindOf(owner) === CACHE) {
      if (isLookupFrame(owner)) return []
      return store.nodeTypes.filter(type => cacheStep(type, defaultConfig(type)))
    }
    return store.nodeTypes
  }
  const node = canvasNodes.value.get(state.id)
  if (!node) return []
  const trigger = typeOf(state.id)?.trigger ?? store.typeMap.get(node.data.type)?.trigger
    ?? (edges.value.some(e => e.target === state.id) ? false : undefined)
  return replacementChoices(store.nodeTypes, node.data.type, trigger, !!loopOwner(state.id))
})
const pendingPath = computed(() => {
  const state = quickAdd.value
  const line = state && 'line' in state ? state.line : undefined
  if (!line) return ''
  const { from, to } = line
  const dir = line.side === 'source' ? 1 : -1
  const dx = Math.max(40, Math.abs(to.x - from.x) / 2) * dir
  return `M ${from.x} ${from.y} C ${from.x + dx} ${from.y}, ${to.x - dx} ${to.y}, ${to.x} ${to.y}`
})

// --- connection target highlight -----------------------------------------
const connection = useConnection<Node<NodeData>>()
/** Node whose body is under the pointer while a connection is dragged. */
const hoverNodeId = ref<string>()

function trackPointer(event: PointerEvent) {
  lastPointer = { x: event.clientX, y: event.clientY }
  if (!connection.value.inProgress) {
    hoverNodeId.value = undefined
    return
  }
  // Touch moves keep targeting the start handle, so hit-test by position.
  const hit = document.elementFromPoint(event.clientX, event.clientY)
  hoverNodeId.value = hit?.closest('[data-node-description]') ? undefined : hit?.closest<HTMLElement>('.vue-flow__node')?.dataset.id
}

/** Connection to the first free compatible port of `nodeId`, for a drag started at `from`. */
function bodyConnection(from: QuickAddLink, nodeId: string): Connection | undefined {
  if (nodeId === from.nodeId) return undefined
  const node = nodes.value.find((n) => n.id === nodeId)
  if (!node?.data) return undefined
  const type = typeOf(nodeId)
  const candidates: Connection[] = from.side === 'source'
    ? inputPorts(type, node.data.config).map((p) => ({ source: from.nodeId, sourceHandle: from.port, target: nodeId, targetHandle: p }))
    : outputPorts(type, node.data.config, node.data.settings, node.data.runtimePorts)
      .map((p) => ({ source: nodeId, sourceHandle: p, target: from.nodeId, targetHandle: from.port }))
  return candidates.find((c) => validConnection(c))
}

const connectTarget = computed(() => {
  const c = connection.value
  if (!c.inProgress || readonly.value) return undefined
  if (c.toNode && c.toHandle) return { nodeId: c.toNode.id, valid: c.isValid !== false }
  const id = hoverNodeId.value
  if (!id) return undefined
  const from: QuickAddLink = { nodeId: c.fromHandle.nodeId, port: port(c.fromHandle.id), side: c.fromHandle.type }
  if (id === from.nodeId) return undefined
  return { nodeId: id, valid: !!bodyConnection(from, id) }
})

provide(quickAddKey, {
  enabled: computed(() => !readonly.value && loaded.value),
  connectedOutputs: computed(() => new Set(edges.value.map((e) => outputKey(e.source, port(e.sourceHandle))))),
  open: openQuickAddBeside,
  connectTarget,
})
watch(readonly, clearConnectionActions)
watch(() => nodes.value, (current) => {
  const state = quickAdd.value
  const link = state && 'link' in state ? state.link : undefined
  if (link && !current.some((node) => node.id === link.nodeId)) closeQuickAdd()
})
watch(activeEdge, (edge) => {
  const state = quickAdd.value
  if (state?.placement === 'edge' && (!edge || !sameConnection(state.edge, edge))) closeQuickAdd()
})

function onConnectEnd({ event, connectionState }: { event: MouseEvent | TouchEvent; connectionState: FinalConnectionState }) {
  hoverNodeId.value = undefined
  const from = connectionState.fromHandle
  if (readonly.value || !from || connectionState.toHandle) return
  const point = 'changedTouches' in event ? event.changedTouches[0] : event
  if (!point) return
  const side = from.type
  const link: QuickAddLink = { nodeId: from.nodeId, port: port(from.id), side }
  const hit = document.elementFromPoint(point.clientX, point.clientY)
  if (hit?.closest('[data-node-description]')) return
  // Released on a node's body: connect to its first free compatible port.
  const nodeId = hit?.closest<HTMLElement>('.vue-flow__node')?.dataset.id
  if (nodeId) {
    const c = bodyConnection(link, nodeId)
    if (c) connect(c)
    return
  }
  // Only a release over empty canvas opens the popup, not one over a control or the minimap.
  if (!hit?.closest('.vue-flow') || hit.closest('.vue-flow__handle, .vue-flow__controls, .vue-flow__minimap, .vue-flow__panel, .vue-flow__edge-toolbar')) return
  if (side === 'target' && !inputPortFree(edges.value, link.nodeId, link.port)) return
  const anchor = { x: point.clientX, y: point.clientY }
  closeQuickAdd()
  quickAdd.value = {
    anchor,
    link,
    need: side === 'source' ? 'input' : 'output',
    placement: 'point',
    line: { from: flowToScreenPosition(connectionState.from), to: anchor, side },
  }
}

function onPaneClick() {
  // A connector drop can emit a click after Quick Add has focused its search box.
  if (quickAdd.value) return
  selectedId.value = undefined
  selectedEdgeId.value = undefined
  canvas.value?.focus({ preventScroll: true })
}

/** "+" stub next to an unconnected output. */
function openQuickAddBeside(nodeId: string, portId: string, anchor: HTMLElement) {
  if (readonly.value) return
  const rect = anchor.getBoundingClientRect()
  closeQuickAdd()
  quickAdd.value = {
    anchor: { x: rect.right, y: rect.top },
    link: { nodeId, port: portId, side: 'source' },
    need: 'input',
    placement: 'beside',
  }
}

/** Tab on the canvas: after the selected node, or unconnected at the pointer. */
function openQuickAddFromKeyboard() {
  const from = selected.value
  const fromPort = from?.data && from.data.type !== LINK_OUT
    ? outputPorts(typeOf(from.id), from.data.config, from.data.settings, from.data.runtimePorts)[0]
    : undefined
  const rect = canvas.value?.getBoundingClientRect()
  const anchor = lastPointer ?? (rect
    ? { x: rect.left + rect.width / 2, y: rect.top + rect.height / 3 }
    : { x: window.innerWidth / 2, y: window.innerHeight / 3 })
  quickAdd.value = from && fromPort
    ? { anchor, link: { nodeId: from.id, port: fromPort, side: 'source' }, need: 'input', placement: 'beside' }
    : { anchor, placement: 'point' }
}

function replacementSnapshot(id: string) {
  const node = canvasNodes.value.get(id)
  return JSON.stringify([props.id, node?.data, node?.position, node?.parentId, boundLoop(id)?.data,
    edges.value.filter(e => e.source === id || e.target === id).map(e => [e.source, e.sourceHandle, e.target, e.targetHandle])])
}

function openReplacement(id: string) {
  const node = canvasNodes.value.get(id)
  if (!node || !replaceable(node.data.type) || readonly.value || runBusy.value || paused.value) return
  const position = absolute(node, canvasNodes.value)
  closeQuickAdd()
  quickAdd.value = {
    placement: 'replace', id, snapshot: replacementSnapshot(id),
    anchor: flowToScreenPosition({ x: position.x + (node.measured?.width ?? 220), y: position.y }),
  }
}

async function replaceNode(state: ReplaceQuickAdd, kind: string) {
  const { id, snapshot } = state
  const node = canvasNodes.value.get(id)
  const type = quickTypes.value.find(t => t.type === kind)
  const current = () => !readonly.value && !runBusy.value && !paused.value
    && snapshot === replacementSnapshot(id) && store.typeMap.get(kind) === type
  const stale = () => toast.error('The node, its connections or the editor changed. Try replacing it again.')
  if (!node || !type || !current()) {
    closeQuickAdd(true)
    stale()
    return
  }
  const data = freshData(node.data, type)
  const previous = typeOf(id)
  const inspection = new AbortController()
  state = { ...state, inspection }
  quickAdd.value = state
  let changed = false
  const stop = watch(current, valid => { if (!valid) changed = true }, { flush: 'sync' })
  try {
    let oldPorts = node.data.runtimePorts
    try {
      const inspect = async (target: NodeData) => (await flowClient.inspectNodePorts({
        type: target.type, behaviorVersion: target.behaviorVersion, configJson: JSON.stringify(target.config),
      }, { signal: inspection.signal })).outputs
      if (hasRuntimePorts(previous) && !oldPorts) oldPorts = await inspect(node.data)
      if (hasRuntimePorts(type)) data.runtimePorts = await inspect(data)
    } catch (error) {
      if (quickAdd.value === state) {
        closeQuickAdd(true)
        notifyError('Could not load node ports', { error })
      }
      return
    }
    if (quickAdd.value !== state) return
    closeQuickAdd()
    if (changed || !current()) return stale()
    const inputs = inputPorts(type, data.config)
    const outputs = outputPorts(type, data.config, undefined, data.runtimePorts)
    if (loopOwner(id) && (!inputs.includes('main') || !outputs.includes('main'))) {
      toast.error('Choose a step with a main input and output.')
      return
    }
    const before = outputPorts(previous, node.data.config, node.data.settings, oldPorts)
    const allowed = (edge: Edge) => linkAllowed(edge, step => step === id ? type.type : kindOf(step))
    const remap = () => replacementEdges(id, edges.value, before, inputs, outputs, allowed)
    const losses = remap().lost.map(e =>
      `${nodeName(e.source)} (${port(e.sourceHandle)}) → ${nodeName(e.target)} (${port(e.targetHandle)})`)
    for (const key of Object.keys(parseConfig(node.data.pinData ?? ''))) losses.push(`Pinned output: ${key}`)
    const owner = boundLoop(id)
    const source = preset(id, data, outputs)
    const reset = owner && (source?.port !== owner.data.config.port || !source?.targets.includes(String(owner.data.config.target)))
    if (reset) losses.push(`Pagination control for ${nodeName(owner.id)} (switches to For each)`)
    if (losses.length && !await confirm({
      title: `Replace ${nodeName(id)} with ${type.displayName}?`,
      message: `This removes: ${losses.join('; ')}. Undo restores the previous node and connections.`,
      confirmLabel: 'Replace node',
    })) return
    if (changed || !current()) return stale()
    stop()
    // Preserve unrelated edits made while confirmation was open.
    const { kept } = remap()
    if (reset) resetControl(owner.id)
    nodes.value = nodes.value.map(n => n.id === id ? { ...n, data, selected: true } : n.selected ? { ...n, selected: false } : n)
    edges.value = kept.map(e => e.selected ? { ...e, selected: false } : e)
    if (breakpoints.value.has(id)) toggleBreakpoint(id)
    selectedEdgeId.value = undefined
    showDetails(id)
    rememberNodeType(kind)
  } finally {
    stop()
  }
}

function pickQuickAdd(type: string) {
  const state = quickAdd.value
  if (!state || readonly.value) return
  if (state.placement === 'replace') {
    if (!state.inspection) void replaceNode(state, type)
    return
  }
  if (state.placement === 'edge') {
    if (!state.inspection) void insertOnEdge(type, state)
    return
  }
  closeQuickAdd()
  const nodeType = store.typeMap.get(type)
  const linked = state.link && nodes.value.find((node) => node.id === state.link?.nodeId)
  let position: XY
  if (state.placement === 'beside' && linked) {
    position = freeSpot(linked.position.x + 280, linked.position.y)
  } else {
    position = placeAtPoint(nodeType, defaultConfig(nodeType), screenToFlowPosition(state.anchor), state.link?.side)
    if (overlaps(position, nodes.value)) position = freeSpot(position.x, position.y)
  }
  void insertNode(type, position, state.link)
}

/** Tab opens quick add only when the canvas itself has focus, so it does not hijack form navigation. */
function isCanvasFocus(target: EventTarget | null) {
  if (target === document.body || target === canvas.value) return true
  return target instanceof Element && target.matches('.vue-flow, .vue-flow__pane, .vue-flow__renderer')
}

function loopOwner(id: string) {
  const parent = canvasNodes.value.get(id)?.parentId
  return parent && ownsBody(kindOf(parent) ?? '') ? parent : undefined
}

function isLookupFrame(id: string) {
  const data = canvasNodes.value.get(id)?.data
  return data?.type === CACHE && lookupMode(data.config)
}

function isCacheBody(id: string) {
  const parent = canvasNodes.value.get(id)?.parentId
  return !!parent && kindOf(parent) === CACHE
}

function validConnection(c: Connection | Edge, wires = edges.value): boolean {
  if (!linkAllowed(c, kindOf)) return false
  const owner = c.sourceHandle === 'body' ? c.source : loopOwner(c.source)
  if (owner && kindOf(c.target) === CACHE) return false
  if (owner && kindOf(owner) === CACHE) {
    const target = canvasNodes.value.get(c.target)
    if (!target || target.data.pinData || !cacheStep(typeOf(c.target), target.data.config, target.data.runtimePorts)) return false
    if (isLookupFrame(owner) && (c.source !== owner || target.data.type !== 'core.http')) return false
  }
  if (owner || loopOwner(c.target)) {
    const existing = wires.find(e => e.target === c.target)
    if (existing) return existing.source === c.source && existing.sourceHandle === c.sourceHandle && existing.targetHandle === c.targetHandle
    if (!owner || c.target === owner || port(c.targetHandle) !== 'main'
      || (c.sourceHandle !== 'body' && port(c.sourceHandle) !== 'main')
      || wires.some(e => (e.source === c.source && e.sourceHandle === c.sourceHandle)
        || (e.source === c.target && e.sourceHandle !== 'body'))) return false
  }
  const data = nodes.value.find((node) => node.id === c.target)?.data
  const target = store.resolve(data)
  return !!target && !target.trigger && inputPorts(target, data?.config).includes(port(c.targetHandle))
    && connectionAvailable(c, wires)
}

function connect(c: Connection) {
  if (readonly.value || !validConnection(c)) return
  edges.value = [...edges.value, graphEdge(c.source, c.sourceHandle, c.target, c.targetHandle)]
}

// --- connection actions ---------------------------------------------------
function closeQuickAdd(restoreFocus = false) {
  const state = quickAdd.value
  quickAdd.value = undefined
  if (state?.placement === 'replace') {
    state.inspection?.abort()
    if (restoreFocus) void nextTick(() => canvas.value?.focus({ preventScroll: true }))
    return
  }
  if (state?.placement !== 'edge') return
  state.inspection?.abort()
  if (restoreFocus) {
    void nextTick(() => {
      if (state.button.isConnected) state.button.focus({ preventScroll: true })
    })
  }
}

function clearConnectionActions() {
  closeQuickAdd()
  selectedEdgeId.value = undefined
}

function selectEdge(id: string) {
  if (selectedEdgeId.value !== id) closeQuickAdd()
  selectedEdgeId.value = id
  selectedId.value = undefined
}

function onEdgeClick({ edge }: EdgeMouseEvent<Edge<EdgeData>>) {
  canvas.value?.focus({ preventScroll: true })
  selectEdge(edge.id)
}

function onNodeClick({ node, event }: NodeMouseEvent<Node<NodeData>>) {
  clearConnectionActions()
  canvas.value?.focus({ preventScroll: true })
  if (event.shiftKey || event.ctrlKey || event.metaKey) return
  selectedId.value = node.id
}

function onNodeDoubleClick({ node, event }: NodeMouseEvent<Node<NodeData>>) {
  if (!event.shiftKey && !event.ctrlKey && !event.metaKey) openNodeDetails(node.id)
}

function onCanvasKeyCapture(event: KeyboardEvent) {
  if (resizing.value) return
  if (event.defaultPrevented || event.isComposing || !loaded.value || auth.tenantContextStale ||
    dragging.value || flowState.userSelectionActive || connection.value.inProgress ||
    quickAdd.value || nodeMenu.value || canvasMenuPoint.value || event.altKey || event.ctrlKey || event.metaKey) return
  const target = event.target
  if (!(target instanceof Element) || !(isCanvasFocus(target) ||
    target.matches('.vue-flow__node, .vue-flow__nodesselection-rect'))) return
  if (!event.shiftKey && (event.key === 'Enter' || event.key === 'Escape')) {
    // Handle focused nodes before Vue Flow's own selection shortcuts.
    event.preventDefault()
    event.stopPropagation()
    if (event.repeat) return
    if (event.key === 'Enter') {
      const id = target.matches('.vue-flow__node') ? target.getAttribute('data-id') : selectedId.value
      if (id) openNodeDetails(id)
    } else if (detailsOpen.value && selected.value) {
      closeDetails()
    } else {
      resetSelectedElements()
      flowState.nodesSelectionActive = false
      selectedId.value = undefined
      selectedEdgeId.value = undefined
    }
    return
  }
  selectToSide(event)
}

function selectToSide(event: KeyboardEvent) {
  if (readonly.value || !event.shiftKey || (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight')) return
  const anchor = selected.value
  if (!anchor?.selected) return

  // Capture before Vue Flow moves focused nodes with Shift+Arrow.
  event.preventDefault()
  event.stopPropagation()
  if (event.repeat) return
  const ids = connectedOnSide(anchor, canvasNodes.value, edges.value, event.key === 'ArrowRight' ? 'right' : 'left')
  nodes.value = nodes.value.map(node => {
    const select = ids.has(node.id)
    return !!node.selected === select ? node : { ...node, selected: select }
  })
}

function onCanvasKey(event: KeyboardEvent) {
  if (resizing.value) return
  if (event.defaultPrevented || !loaded.value || auth.tenantContextStale ||
    quickAdd.value || nodeMenu.value || canvasMenuPoint.value || event.altKey || event.ctrlKey || event.metaKey) return
  const target = event.target
  if (!(target instanceof Element) || !(isCanvasFocus(target) ||
    target.matches('.vue-flow__node, .vue-flow__edge, .vue-flow__nodesselection-rect'))) return
  // WebKit can navigate back on Backspace even when a read-only node has focus.
  if (event.key === 'Backspace') event.preventDefault()
  if (readonly.value) return
  if (isCanvasFocus(target) && (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10'))) {
    event.preventDefault()
    openCanvasMenu(canvasCenter())
    return
  }
  if (!event.shiftKey && ['d', 'delete', 'backspace'].includes(event.key.toLowerCase())) {
    if (dragging.value || event.isComposing || document.querySelector('[role="menu"], [role="dialog"], [role="alertdialog"]')) return
    event.preventDefault()
    if (event.repeat) return
    const selection = nodes.value.filter(node => node.selected)
    if (event.key.toLowerCase() === 'd') {
      const eligible = selection.filter(node => canToggleNode(node.data))
      const disabled = eligible.some(node => !node.data?.disabled)
      setDisabled(eligible, disabled)
    } else if (selection.length) {
      const single = selection.length === 1 ? selection[0] : undefined
      if (single && (single.data.type === GROUP || ownsBody(single.data.type))) void unwrap(single.id)
      else void deleteElements({ nodes: selection })
    } else if (activeEdge.value) {
      void removeConnection(activeEdge.value.id)
    }
    return
  }
  if (!(target instanceof SVGElement) || !target.matches('.vue-flow__edge')) return
  const id = target.dataset.id
  if (!id) return
  if (event.key === 'Enter' || event.key === ' ') {
    event.preventDefault()
    const edge = edges.value.find((candidate) => candidate.id === id)
    if (edge && !edge.selected) addSelectedEdges([edge])
    selectEdge(id)
  } else if (event.key === 'Tab' && !event.shiftKey && activeEdge.value?.id === id) {
    const insert = canvas.value?.querySelector<HTMLButtonElement>('.vue-flow__edge-toolbar button')
    if (insert) {
      event.preventDefault()
      insert.focus({ preventScroll: true })
    }
  }
}

function openEdgeInsertion(edgeId: string, position: XY, button: HTMLButtonElement) {
  const edge = activeEdge.value
  if (edge?.id !== edgeId) return
  closeQuickAdd()
  const rect = button.getBoundingClientRect()
  quickAdd.value = {
    placement: 'edge', need: 'both', edge, position, button,
    anchor: { x: rect.right, y: rect.top },
  }
}

async function removeConnection(id: string) {
  if (activeEdge.value?.id !== id) return
  const { deletedEdges } = await deleteElements({ edges: [{ id }] })
  if (deletedEdges.length) {
    await nextTick()
    canvas.value?.focus({ preventScroll: true })
  }
}

async function insertOnEdge(type: string, state: EdgeQuickAdd) {
  const owner = loopOwner(state.edge.target)
  const candidate = store.typeMap.get(type)
  if ((owner && kindOf(owner) === CACHE && (isLookupFrame(owner) || !cacheStep(candidate, defaultConfig(candidate))))
    || (type === CACHE && (owner || state.edge.sourceHandle === 'body'))) {
    closeQuickAdd(true)
    toast.info('Connect to the Cache frame outside the loop.')
    return
  }
  if (boundLoop(state.edge.target)) {
    closeQuickAdd(true)
    toast.info('Insert after the pagination source. It must remain first in the loop.')
    return
  }
  const nodeType = store.typeMap.get(type)
  if (!nodeType) {
    closeQuickAdd(true)
    notifyError('Could not insert node', { message: 'This node type is no longer available.' })
    return
  }
  const config = defaultConfig(nodeType)
  let runtimePorts: string[] | undefined
  if (hasRuntimePorts(nodeType)) {
    const inspection = new AbortController()
    state = { ...state, inspection }
    quickAdd.value = state
    try {
      const { outputs } = await flowClient.inspectNodePorts({ type, behaviorVersion: nodeType.behaviorVersion, configJson: JSON.stringify(config) }, { signal: inspection.signal })
      runtimePorts = outputs
    } catch (error) {
      if (quickAdd.value === state) {
        closeQuickAdd(true)
        notifyError('Could not load ports for the new node', { error })
      }
      return
    }
  }
  const edge = activeEdge.value
  if (quickAdd.value !== state || !edge || !sameConnection(edge, state.edge)) return

  const ports = insertionPorts(nodeType, config, runtimePorts)
  const source = nodes.value.find((node) => node.id === state.edge.source)?.data
  const target = nodes.value.find((node) => node.id === state.edge.target)?.data
  const sourceType = typeOf(state.edge.source)
  const id = nextNodeId(type, nodes.value.map((node) => node.id))
  const nextEdges = ports && source && sourceType && splitEdge(
    edges.value, state.edge, id, ports,
    outputPorts(sourceType, source.config, source.settings, source.runtimePorts),
    typeOf(state.edge.target),
    target?.config,
  )
  if (!nextEdges) {
    closeQuickAdd(true)
    notifyError('Could not insert node', { message: 'The connection or the node’s default ports are no longer available.' })
    return
  }
  closeQuickAdd()
  selectedEdgeId.value = undefined
  let position = placeAtPoint(nodeType, config, state.position, undefined, runtimePorts)
  if (overlaps(position, nodes.value)) position = freeSpot(position.x, position.y)
  // Both refs change in the same tick; the snapshot watcher records one edit.
  nodes.value = [
    ...nodes.value.map((node) => node.selected ? { ...node, selected: false } : node),
    { id, type: NODE_COMPONENT, position, data: { type, behaviorVersion: nodeType.behaviorVersion, config, runtimePorts, disabled: false }, selected: true },
  ]
  edges.value = nextEdges.map((edge) => edge.selected ? { ...edge, selected: false } : edge)
  showDetails(id)
  rememberNodeType(type)
}

let portEdit = 0
async function updateConfig(config: Config) {
  const edit = ++portEdit
  const id = selectedId.value
  const data = selected.value?.data
  if (!id || !data || readonly.value) return
  const type = typeOf(id)
  if (type?.type === 'core.note') return editNote(id, config)
  const parent = selected.value?.parentId
  if (data.type === CACHE && lookupMode(config) !== lookupMode(data.config)) {
    const chain = steps(id, edges.value)
    const body = canvasNodes.value.get(chain[0])
    if (lookupMode(config)) {
      if (chain.length > 1) return toast.error('A per-item lookup needs one HTTP Request v2.')
      try {
        config = { ...config, inputs: body ? lookupInputs(draft().nodes.find(n => n.id === body.id)) : [] }
      } catch (error) {
        return toast.error(errorMessage(error))
      }
    } else {
      if (edges.value.some(e => e.source === id && e.sourceHandle === 'error'))
        return toast.error('Disconnect the frame error output before switching modes.')
    }
    const settings = lookupMode(config) ? body?.data.settings : data.settings
    nodes.value = nodes.value.map(n => n.id === id || n.id === body?.id
      ? { ...n, data: { ...n.data, settings: (n.id === id) === lookupMode(config) ? settings : undefined,
        config: n.id === id ? config : n.data.config } } : n)
    return
  }
  if (parent && isLookupFrame(parent)) {
    try {
      const inputs = cacheInputs(config)
      nodes.value = nodes.value.map(n => n.id === parent
        ? { ...n, data: { ...n.data, config: { ...n.data.config, inputs } } } : n)
    } catch {
      // Permit intermediate edits. The composed graph is validated before save.
    }
  }
  if (type?.type === 'core.approval') {
    const outputs = outputPorts(type, config)
    if (edges.value.some(e => e.source === id && !outputs.includes(port(e.sourceHandle)))) {
      notifyError('Disconnect the decision before removing or changing its output key.')
      return
    }
  }
  const previous = data.config.operation
  // A loop body has no place for two outputs. Choose the filter in the same edit.
  if (previous !== 'exists' && loopOwner(id) && rowExistsBranches(data.type, config)) {
    if (!supportsRowExistsFilter(data.type, data.behaviorVersion)) {
      toast.error(`Upgrade this node to v${rowExistsFilterVersion(data.type)} to use Row Exists in a loop.`)
      return
    }
    config = { ...config, existsOutput: 'filter' }
  }
  const table = type?.type === 'core.internal_table'
  const list = (previous ?? 'list') === 'list'
  const leaving = table && list && (config.operation ?? 'list') !== 'list'
  const reroute = previous === 'exists' && config.operation === 'exists'
    && (data.config.existsOutput ?? 'branches') !== (config.existsOutput ?? 'branches')
  const toggle = table && (type.behaviorVersion ?? 1) >= 2 && list && data.config.pagination !== config.pagination
  // Inspect incomplete SQL or KV configurations only if an output could be lost.
  const existsTransition = hasLocalExistsPorts(type?.type) && (reroute || previous !== config.operation
    && (previous === 'exists' || config.operation === 'exists'))
  const proposed = existsTransition ? outputPorts(type, config, data.settings) : []
  const owner = boundLoop(id)
  const losesBinding = owner && !preset(id, { ...data, config }, table
    ? ((data.behaviorVersion ?? 1) === 1 || config.pagination === true ? ['page'] : [])
    : outputPorts(type, config, undefined, data.runtimePorts))?.targets.includes(String(owner.data.config.target))
  const inspect = losesBinding || table && (toggle || reroute || (previous ?? 'list') !== (config.operation ?? 'list'))
    || existsTransition && (edges.value.some(e => e.source === id && !proposed.includes(port(e.sourceHandle)))
      || Object.keys(parseConfig(data.pinData || '{}')).some(key => !proposed.includes(key)))
  if (hasRuntimePorts(type) && !inspect) {
    if (type?.type === 'ai.decide' || type?.type === 'ai.yesNo') {
      const remap = remapDecision(data.config, config)
      edges.value = edges.value.flatMap(edge => {
        if (edge.source !== id) return [edge]
        const sourceHandle = remap(port(edge.sourceHandle))
        return sourceHandle === undefined ? [] : [{ ...edge, sourceHandle }]
      })
      if (data.pinData) {
        const pins = Object.entries(parseConfig(data.pinData)).flatMap(([key, value]) => {
          const target = remap(key)
          return target === undefined ? [] : [[target, value]]
        })
        data.pinData = pins.length ? JSON.stringify(Object.fromEntries(pins)) : ''
      }
    }
    nodes.value = nodes.value.map((node) => node.id === id && node.data
      ? { ...node, data: { ...node.data, config } } : node)
    return
  }
  // Drop edges whose configured port disappeared (e.g. a Switch rule or Merge input).
  let runtimePorts: string[] | undefined
  if (inspect && type) {
    const clear = leaving || (toggle && config.pagination !== true)
    if (clear) config = { ...setParameterExpression(config, 'cursor'), cursor: undefined }
    const snapshot = () => JSON.stringify([selectedId.value, selected.value?.data, readonly.value,
      typeOf(id)?.behaviorVersion, edges.value.filter(e => e.source === id || e.target === id)])
    const stop = watch(snapshot, () => { if (portEdit === edit) portEdit++ }, { flush: 'sync' })
    try {
      const { outputs } = await flowClient.inspectNodePorts({
        type: data.type, behaviorVersion: data.behaviorVersion, configJson: JSON.stringify(config),
      })
      if (edit !== portEdit) return
      if (table) runtimePorts = outputs
      const allowed = outputPorts(type, config, data.settings, outputs)
      const losses = edges.value.filter(e => e.source === id && !allowed.includes(port(e.sourceHandle)))
        .map(e => `${port(e.sourceHandle)} → ${nodes.value.find(n => n.id === e.target)?.data?.name || e.target}`)
      if (losesBinding && owner) losses.push(`Pagination control for ${owner.id} (switches to For each)`)
      for (const key of Object.keys(parseConfig(data.pinData || '{}'))) {
        if (!allowed.includes(key)) losses.push(`Pinned output: ${key}`)
      }
      const cursor = parameterExpression(data.config, 'cursor') ?? data.config.cursor
      if (clear && cursor) losses.push(`Page cursor: ${cursor}`)
      if (losses.length && !await confirm({
        title: 'Remove incompatible connections and data?',
        message: `This change removes: ${losses.join('; ')}. You can undo the change.`,
        confirmLabel: 'Apply change',
      })) return
      if (edit !== portEdit) return
    } catch (error) {
      if (edit === portEdit) notifyError('Could not inspect node ports', { error })
      return
    } finally {
      stop()
    }
  }
  const ports = outputPorts(type, config, data.settings, runtimePorts)
  const inputs = type ? inputPorts(type, config) : undefined
  if (losesBinding && owner) resetControl(owner.id)
  nodes.value = nodes.value.map((n) => (n.id === id && n.data
    ? { ...n, data: { ...n.data, config, runtimePorts, pinData: pinsOnPorts(n.data.pinData, ports) } } : n))
  edges.value = edges.value.filter((e) => (e.source !== id || ports.includes(port(e.sourceHandle)))
    && (e.target !== id || !inputs || inputs.includes(port(e.targetHandle))))
}

function pluginPackage(schemaJson?: string) {
  if (!schemaJson) return
  try {
    const schema: unknown = JSON.parse(schemaJson)
    if (!schema || typeof schema !== 'object' || !('pluginCredential' in schema)) return
    const binding = schema.pluginCredential
    if (binding && typeof binding === 'object' && 'package' in binding && typeof binding.package === 'string') return binding.package
  } catch {
    return
  }
}

const pluginVersions = computed(() => {
  const data = selected.value?.data
  if (!data?.type.startsWith('tenantpkg.')) return []
  const source = pluginPackage(store.resolve(data)?.configSchemaJson)
  if (!source) return []
  const prefix = data.type.split('@')[0] + '@'
  return store.nodeTypes.flatMap(target => {
    if (!target.type.startsWith(prefix) || target.type === data.type || pluginPackage(target.configSchemaJson) !== source) return []
    return [{ type: target.type, version: target.type.slice(prefix.length).split(':')[0] ?? '' }]
  })
})

const pluginUpgradeCount = usePluginUpgradeCount(() => readonly.value || packageName.value
  ? undefined
  : { id: props.id, draftVersion: draftVersion.value, nodes: nodes.value })
const upgradeSelection = ref<{ id?: string, target?: string }>()
function upgradeDraft() {
  const flow = draft()
  flow.draftVersion = draftVersion.value
  return flow
}
async function upgradeBehavior(pluginType?: string, samples: unknown[] = []) {
  const node = selected.value
  const data = node?.data
  if (!node || !data || readonly.value || paused.value || runBusy.value) return
  if (pluginType) {
    upgradeSelection.value = { id: node.id, target: pluginType }
    return
  }
  const target = store.typeMap.get(data.type)
  const version = target?.behaviorVersion
  if (!target || !version || !store.resolve(data)?.deprecated) return
  const mapping = data.type === 'core.mapFields' && version === 2
  const zone = timezone.value
  let config: Config
  let preview: string
  try {
    const result = await flowClient.previewBuiltInUpgrade({
      type: data.type, source: data.behaviorVersion ?? 1, target: version, configJson: JSON.stringify(data.config),
    })
    if (selected.value?.data !== data || readonly.value || runBusy.value) return
    config = parseConfig(result.configJson)
    preview = result.change
    if (mapping) {
      const { resultsJson } = await flowClient.previewMapping({
        configJson: JSON.stringify(config), rowsJson: JSON.stringify(samples), timezone: zone.preference,
      })
      if (selected.value?.data !== data || readonly.value || runBusy.value) return
      preview += samples.length ? ` Preview (${zone.source}: ${zone.effective}): ${resultsJson.slice(0, 500)}` : ' Validated without sample rows.'
    }
  } catch (error) {
    notifyError('Could not preview the upgrade', { error })
    return
  }
  const accepted = await confirm({
    title: `Upgrade ${target.displayName} to v${version}?`,
    message: `${preview} This changes only the draft. Test it before publishing or use Undo to revert.`,
    confirmLabel: 'Upgrade draft',
  })
  if (!accepted || selected.value?.data !== data || readonly.value || runBusy.value) return
  if (mapping && zone.effective !== timezone.value.effective) {
    notifyError('The flow time zone changed. Preview the upgrade again.')
    return
  }
  try {
    const ports = await flowClient.inspectNodePorts({ type: target.type, behaviorVersion: version, configJson: JSON.stringify(config) })
    if (selected.value?.data !== data || readonly.value || runBusy.value) return
    const outputs = outputPorts(target, config, data.settings, ports.outputs)
    if (edges.value.some((edge) => (edge.source === node.id && !outputs.includes(port(edge.sourceHandle)))
      || (edge.target === node.id && !ports.inputs.includes(port(edge.targetHandle))))) {
      notifyError('Upgrade would disconnect a port')
      return
    }
    nodes.value = nodes.value.map((n) => n.id === node.id
      ? { ...n, data: { ...data, type: target.type, behaviorVersion: version, config, runtimePorts: hasRuntimePorts(target) ? ports.outputs : undefined } } : n)
  } catch (error) {
    notifyError('Could not validate the upgrade', { error })
  }
}

function updateNodeSettings(settings: NodeSettings) {
  const node = selected.value
  const data = node?.data
  if (!node || !data || readonly.value) return
  const ports = outputPorts(typeOf(node.id), data.config, settings, data.runtimePorts)
  nodes.value = nodes.value.map((n) => n.id === node.id
    ? { ...n, data: { ...data, settings, pinData: pinsOnPorts(data.pinData, ports) } } : n)
  edges.value = edges.value.filter((edge) => edge.source !== node.id || ports.includes(port(edge.sourceHandle)))
}

function pinsOnPorts(pinData: string | undefined, ports: string[]) {
  if (!pinData) return pinData
  const entries = Object.entries(parseConfig(pinData)).filter(([port]) => ports.includes(port))
  return entries.length ? JSON.stringify(Object.fromEntries(entries)) : ''
}

function openCanvasContextMenu(event: MouseEvent) {
  if (resizing.value) return
  if (readonly.value || !(event.target instanceof Element)
    || !event.target.matches('.vue-flow__pane, .vue-flow__nodesselection-rect')) return
  event.preventDefault()
  openCanvasMenu({ x: event.clientX, y: event.clientY })
}

function openCanvasMenu(point: XY) {
  if (dragging.value || flowState.userSelectionActive || flowState.paneDragging || connection.value.inProgress) return
  nodeMenu.value = undefined
  clearConnectionActions()
  canvasMenuPoint.value = point
}

function dismissCanvasMenu() {
  canvasMenuPoint.value = undefined
  void nextTick(() => canvas.value?.focus({ preventScroll: true }))
}

function addStickyNote() {
  const point = canvasMenuPoint.value
  if (point && canAddStickyNote.value) void addNode('core.note', screenToFlowPosition(point))
}

function openNodeContextMenu({ event, node }: NodeMouseEvent<Node<NodeData>>) {
  if (resizing.value) return
  event.preventDefault()
  event.stopPropagation()
  // Shift-click selection does not always have a selection rectangle.
  if (!readonly.value && event instanceof MouseEvent && node.selected
    && nodes.value.some(other => other.selected && other.id !== node.id)) {
    openCanvasMenu({ x: event.clientX, y: event.clientY })
    return
  }
  nodeMenu.value = event instanceof MouseEvent
    ? { id: node.id, point: { x: event.clientX, y: event.clientY } }
    : { id: node.id }
}

function setNodeMenuOpen(id: string, open: boolean) {
  if (open) nodeMenu.value = { id }
  else if (nodeMenu.value?.id === id) nodeMenu.value = undefined
}

function canToggleNode(data: NodeData | undefined) {
  return !!data && (data.disabled || !!bypassPort(store.resolve(data), data.config, data.runtimePorts))
}

function toggleNodeDisabled(id: string) {
  const node = nodes.value.find(node => node.id === id)
  if (node && canToggleNode(node.data)) setDisabled([node], !node.data?.disabled)
}

function setDisabled(selection: Node<NodeData>[], disabled: boolean) {
  if (readonly.value || !selection.length) return
  if (selection.some(node => isLookupFrame(node.parentId ?? '')))
    return toast.info('Disable the Cache frame to pass items through without a request.')
  if (disabled && selection.some(node => boundLoop(node.id))) {
    toast.info('Switch to For each before disabling the pagination source.')
    return
  }
  const ids = new Set(selection.map(node => node.id))
  nodes.value = nodes.value.map(node => ids.has(node.id) && node.data
    ? { ...node, data: { ...node.data, disabled } } : node)
}

function showDetails(id: string) {
  selectedId.value = id
  detailsOpen.value = true
}

function closeDetails() {
  flushNote()
  detailsOpen.value = false
  canvas.value?.focus({ preventScroll: true })
}

async function replacementSaved() {
  closeDetails()
  await nextTick()
  if (!dirty.value) await sync.refresh('reconcile')
}

function openNodeDetails(id: string) {
  const node = nodes.value.find((node) => node.id === id)
  if (!node) return
  addSelectedNodes([node])
  showDetails(id)
}

async function openDescription(id: string) {
  openNodeDetails(id)
  await nextTick()
  if (selectedId.value === id) nodePanel.value?.openDescription()
}

function resetControl(id: string) {
  nodes.value = nodes.value.map(n => n.id === id
    ? { ...n, data: { ...n.data, config: changeMode(n.data.config, 'forEach') } } : n)
}

const beforeDelete: OnBeforeDelete<Node<NodeData>, Edge<EdgeData>> = async ({ nodes: removed, edges: wires }) => {
  if (readonly.value) return false
  const frame = removed.find(n => n.data.type === GROUP || ownsBody(n.data.type))
  if (frame) {
    // Vue Flow includes hidden descendants when deleting a parent.
    // Unwrap a single frame instead of cascading through its contents.
    const owned = descendants(nodes.value, new Set([frame.id]))
    if (removed.every(n => owned.has(n.id))) await unwrap(frame.id)
    else toast.info('Unwrap or ungroup frames before deleting a mixed selection.')
    return false
  }
  if (preservesTrigger(triggerIds.value, removed.map(node => node.id))) {
    const privateSteps = removed.filter(n => isCacheBody(n.id))
    if (privateSteps.length) {
      if (privateSteps.length !== removed.length) {
        toast.info('Delete the steps inside Cache separately.')
        return false
      }
      // Reconnect surviving steps in chain order. Removing only incident
      // edges would move the entire tail outside Cache.
      const deleted = new Set(removed.map(n => n.id))
      const frames = new Set(privateSteps.map(n => loopOwner(n.id)))
      const next = edges.value.filter(e => !deleted.has(e.source) && !deleted.has(e.target))
      for (const id of frames) {
        if (!id) continue
        const chain = steps(id, edges.value).filter(step => !deleted.has(step))
        let source = id
        for (const target of chain) {
          if (!next.some(e => e.target === target)) {
            next.push(graphEdge(source, source === id ? 'body' : 'main', target, 'main'))
          }
          source = target
        }
      }
      onEdgesDeleted(wires)
      onNodesDeleted(removed)
      nodes.value = nodes.value.filter(n => !deleted.has(n.id))
      edges.value = next
      arrange()
      return false
    }
    if (wires.some(e => isCacheBody(e.target))) {
      toast.info('Delete a step or unwrap Cache to change this connection.')
      return false
    }
    const affected = nodes.value.filter(n => controlled(n.data) && n.data.config.mode === 'pagination'
      && (removed.some(step => step.id === n.data.config.source) || wires.some(e => e.source === n.id && e.sourceHandle === 'body')))
    if (affected.length) {
      if (!await confirm({ title: 'Remove pagination control?', message: `Switch ${affected.map(n => n.id).join(', ')} to For each and remove the source binding.`, confirmLabel: 'Remove binding' })) return false
      if (readonly.value || affected.some(n => !nodes.value.includes(n))) return false
    }
    return true
  }
  toast.info('Keep at least one trigger in the flow. Nothing was deleted.')
  return false
}

// Apply the confirmed reset with Vue Flow's deletion, in the same history entry.
function onEdgesDeleted(removed: Edge<EdgeData>[]) {
  for (const edge of removed) {
    if (edge.sourceHandle === 'body' && isLookupFrame(edge.source)) {
      nodes.value = nodes.value.map(n => n.id === edge.source
        ? { ...n, data: { ...n.data, config: { ...n.data.config, inputs: [] } } } : n)
    }
    if (edge.sourceHandle === 'body' && boundLoop(edge.target)?.id === edge.source) resetControl(edge.source)
  }
}

function onNodesDeleted(removed: Node<NodeData>[]) {
  const deleted = new Set(removed.map(n => n.id))
  nodes.value = nodes.value.map(n => {
    if (n.data.type !== GROUP || !members(n).some(id => deleted.has(id))) return n
    return { ...n, data: { ...n.data, config: { ...n.data.config, members: members(n).filter(id => !deleted.has(id)) } } }
  })
  if (removed.some((node) => node.id === selectedId.value)) selectedId.value = undefined
  const remaining = new Set(breakpoints.value)
  let changed = false
  for (const node of removed) changed = remaining.delete(node.id) || changed
  if (changed) breakpoints.value = remaining
}

async function deleteNode(id: string, focusCanvas = false) {
  const { deletedNodes } = await deleteElements({ nodes: [{ id }] })
  if (focusCanvas && deletedNodes.length) {
    await nextTick()
    canvas.value?.focus({ preventScroll: true })
  }
}

// --- execution --------------------------------------------------------------
const runBusy = computed(() => starting.value || run.active
  || (!!debugRun.value && debugRun.value.id === run.runId && !run.state && !run.watchError))
provide(sqlRunContext, computed(() => {
  const node = selected.value
  if (!node?.data || !loaded.value || readonly.value || !auth.operator || auth.tenantContextStale) return
  return {
    flowId: props.id, flowName: name.value, settings: flowSettings.value,
    nodeId: node.id, data: node.data, triggerVersion: store.typeMap.get('trigger.start')?.behaviorVersion,
    packageMember: !!packageName.value, busy: runBusy.value,
  }
}))
const runInput = ref('{}')
const inputKey = () => `rustmation.input.${props.id}`
const inputError = computed(() => {
  try {
    JSON.parse(runInput.value || '{}')
    return ''
  } catch (err) {
    return err instanceof Error ? err.message : String(err)
  }
})

const debugRunVisible = computed(() => !!debugRun.value && debugRun.value.id === run.runId)
const debugAvailable = computed(() => auth.operator && (!stash.value || !!run.runId))
const historyTrace = computed(() => !!stash.value && !debugRunVisible.value)
const traceNodesOnCanvas = computed(() => new Set(nodes.value.map((node) => node.id)))
watch(() => run.runId, () => { traceJump.value = undefined })
watch(showDebug, open => {
  if (!open) debugTab.value = 'logs'
})
const logRevision = computed(() => {
  const current = debugRun.value
  const completed = current && current.id === run.state?.run?.id
    ? debugEntries(run.nodes, current.names).map(entry => [entry.nodeId, entry.finishedAt])
    : run.state?.nodes.filter(node => inspectableLogs.value.has(node.nodeId)).map(node => [node.nodeId, node.finishedAt])
  return JSON.stringify([run.state?.run?.status, run.state?.run?.dataDiscarded, completed])
})
const inspectableLogs = computed(() => new Set(
  nodes.value.filter((node) => node.data?.type === LOG_NODE_TYPE).map((node) => node.id),
))
const upgradeableLogs = computed(() => {
  const ids = new Set<string>()
  if (readonly.value || paused.value || runBusy.value || store.typeMap.get(LOG_NODE_TYPE)?.behaviorVersion !== 3) return ids
  for (const node of nodes.value) {
    if (node.data?.type === LOG_NODE_TYPE && store.resolve(node.data)?.deprecated) ids.add(node.id)
  }
  return ids
})

async function previewLogUpgrade(nodeId: string) {
  if (!upgradeableLogs.value.has(nodeId)) return
  clearConnectionActions()
  openNodeDetails(nodeId)
  await nextTick()
  if (selected.value?.id !== nodeId || !upgradeableLogs.value.has(nodeId)) return
  nodePanel.value?.openParameters()
  await upgradeBehavior()
}

const debugEmptyMessage = computed(() => {
  if (!debugRunVisible.value && !historyTrace.value) {
    return inspectableLogs.value.size
      ? 'Execute the flow to see entries from its Log nodes.'
      : 'Add a Log node to see matching counts and messages here.'
  }
  if (!inspectableLogs.value.size && !debugRun.value?.names.size) return 'This flow has no Log nodes.'
  if (run.watchError) return 'Live updates stopped before any Log entries arrived.'
  if (!run.state || run.active) return 'Waiting for a Log node to finish…'
  return 'No Log nodes ran. Skipped, pinned and reused nodes do not add entries.'
})

function closeDebug() {
  showDebug.value = false
  traceJump.value = undefined
  const control = historyTrace.value && debugTab.value === 'logs' ? 'logs' : 'toggle'
  document.getElementById(`${debugPanelId}-${control}`)?.focus()
}

function centerCanvasOnNode(node: Node<NodeData>) {
  if (!canvas.value) return
  // The node editor changes the canvas width before Vue Flow's resize observer runs.
  const { clientWidth, clientHeight } = canvas.value
  const { x, y } = nodeCenter(node)
  const { zoom } = getViewport()
  void setViewport({ x: clientWidth / 2 - x * zoom, y: clientHeight / 2 - y * zoom, zoom })
}

function focusTraceNode(nodeId: string) {
  const node = nodes.value.find((candidate) => candidate.id === nodeId)
  if (node) centerCanvasOnNode(node)
}

async function showTraceEvidence(nodeId: string) {
  debugTab.value = 'trace'
  traceJump.value = { nodeId, key: (traceJump.value?.key ?? 0) + 1 }
  showDebug.value = true
  await nextTick()
  focusTraceNode(nodeId)
}

async function inspectOutput(nodeId: string, itemIndex?: number) {
  const node = nodes.value.find((candidate) => candidate.id === nodeId)
  if (!node) return
  clearConnectionActions()
  openNodeDetails(node.id)
  await nextTick()
  nodePanel.value?.openOutput(itemIndex)
  await nextTick()
  centerCanvasOnNode(node)
}

async function showFailedNode(node: Node<NodeData> | undefined) {
  if (!node) return
  clearConnectionActions()
  openNodeDetails(node.id)
  await nextTick()
  centerCanvasOnNode(node)
  nodePanel.value?.focusError()
}

const incomingByNode = computed(() => {
  const incoming = new Map<string, Edge<EdgeData>[]>()
  for (const edge of edges.value) {
    const list = incoming.get(edge.target) ?? []
    list.push(edge)
    incoming.set(edge.target, list)
  }
  return incoming
})

const upstreamIds = computed(() => {
  const upstream = new Set<string>()
  const pending = selectedId.value ? [selectedId.value] : []
  while (pending.length) {
    const nodeId = pending.pop()
    if (!nodeId) continue
    for (const edge of incomingByNode.value.get(nodeId) ?? []) {
      if (upstream.has(edge.source) || edge.source === selectedId.value) continue
      upstream.add(edge.source)
      pending.push(edge.source)
    }
  }
  return upstream
})
const upstreamNodes = computed<{ value: string; label: string }[]>((previous) => {
  const options = nodes.value.filter((node) => upstreamIds.value.has(node.id)).map((node) => ({
    value: node.id, label: node.data?.name || store.typeMap.get(node.data?.type ?? '')?.displayName || node.id,
  }))
  if (previous?.length === options.length
    && options.every((option, i) => option.value === previous[i]?.value && option.label === previous[i]?.label)) {
    return previous
  }
  return options
})
const inputTriggers = computed(() => {
  const triggers = upstreamNodes.value.filter(({ value }) => packageName.value
    ? memberTestTriggers.value.some((trigger) => trigger.value === value)
    : typeOf(value)?.trigger && !nodes.value.find((node) => node.id === value)?.data?.disabled)
  return triggers.map(({ value, label }) => ({ value, label: label === value ? label : `${label} (${value})` }))
})
const inputTriggerId = computed(() => {
  const previous = inputTrigger.value ?? debugSession.value?.trigger.id ?? (stash.value ? undefined : runStatus.value?.triggerNodeId)
  if (inputTriggers.value.some(({ value }) => value === previous)) return previous
  return inputTriggers.value.length === 1 ? inputTriggers.value[0]?.value : undefined
})
function countInput(id: string) {
  const incoming = incomingByNode.value.get(id)
  if (!incoming?.length) return
  let total = 0
  for (const edge of incoming) {
    const count = edgeItems(canvasView.value.states, edge)
    if (count === undefined) return
    total += count
  }
  return total
}
const pinPlan = computed(() => {
  const trigger = inputTriggerId.value
  const target = selectedId.value
  if (!trigger || !target || packageName.value || readonly.value || !nodes.value.some(n => n.data?.pinData)) return
  return planPins(nodes.value, edges.value, trigger, target)
})
const needsTrigger = computed(() => pinPlan.value?.needsTrigger ?? true)

// --- data sources and debugging -------------------------------------------
const draftGraph = computed(() => stash.value ?? { nodes: nodes.value, edges: edges.value })
const graphMark = computed(() => markGraph(
  draftGraph.value.nodes, draftGraph.value.edges, flowSettings.value.environment,
  flowZone(flowSettings.value.timezone, tenantZone.value).effective,
))
// While viewing an execution, graphMark describes the stashed editable draft.
function assistantPinPorts(id: string) {
  return stash.value ? undefined : graphMark.value.steps.get(id)?.pinPorts
}
// Remembers which run each captured pin came from, while its items stay the same.
const pinnedFrom = shallowRef(new Map<string, { runId: string; digest: string }>())
function rememberPin(id: string, runId: string, pins: Pins) {
  pinnedFrom.value = new Map(pinnedFrom.value).set(id, { runId, digest: pinDigest(pins) })
}
function pinOrigin(id: string) {
  const source = pinnedFrom.value.get(id)
  return source && graphMark.value.steps.get(id)?.pin === source.digest ? source.runId : undefined
}
const dataSources = useRunSources({
  flowId: () => props.id,
  graph: graphMark,
  current: () => ({ id: run.runId, state: stash.value ? undefined : run.state }),
  excluded: () => staleSampleRun.value,
  trigger: () => inputTrigger.value,
  origin: pinOrigin,
  lookup: () => loaded.value && auth.operator && !stash.value && !packageName.value && !packageSnapshot.value,
})
const debugSession = dataSources.session
const canvasView = computed(() => {
  if (stash.value) return { states: run.nodes, recorded: new Set<string>(), missing: new Set<string>() }
  const { states, recorded } = dataSources.canvas.value
  const executed = debugSession.value?.record.graph.steps
  return {
    states, recorded,
    missing: new Set(executed ? [...graphMark.value.steps]
      .filter(([id, { type }]) => executed.get(id)?.type !== type && !states.has(id)).map(([id]) => id) : []),
  }
})
provide(canvasRun, canvasView)
watch(() => props.id, () => {
  dataSources.clear()
  pinnedFrom.value = new Map()
})

const now = ref(new Date())
useIntervalFn(() => { now.value = new Date() }, 30_000)
watch(() => run.state?.run?.finishedAt, () => { now.value = new Date() })
const sourceNames: Record<string, string> = { webhook: 'Webhook', cron: 'Schedule', manual: 'Manual' }
function viewLabel({ record }: RunView) {
  const status = record.state?.run
  const at = status?.finishedAt || status?.createdAt || ''
  if (record.partial?.action === 'test') return dataLabel('Test', at, now.value)
  if (record.partial) return dataLabel('Loaded input', at, now.value)
  const trigger = status?.trigger ?? ''
  return dataLabel('Execution', at, now.value, sourceNames[trigger] ?? trigger)
}
function toDataView(view: RunView, id: string): DataView {
  const { record, kind, stale } = view
  const state = record.state?.nodes.find(({ nodeId }) => nodeId === id)
  return { value: kind, label: viewLabel(view), runId: record.id, state, stale, version: `${record.state?.run?.finishedAt}` }
}
const inputChoice = ref<DataView['value']>('latest')
watch([selectedId, () => run.runId, debugSession], () => { inputChoice.value = 'latest' })
// A paused node continues with its run's input, whatever the draft pins by now.
const atPause = computed(() => !stash.value && !!paused.value && paused.value.nodeId === selectedId.value)
const directPins = computed(() => pinPlan.value?.direct && !atPause.value ? pinPlan.value.sources : undefined)
function runInputs(id: string) {
  // A trigger's input is the event that started the run.
  return typeOf(id)?.trigger ? dataSources.outputs(id) : dataSources.inputs(id)
}
function inputView(id: string) {
  const views = runInputs(id)
  return (id === selectedId.value ? views.find(({ kind }) => kind === inputChoice.value) : undefined) ?? views[0]
}
const inputViews = computed<DataView[]>(() => {
  const id = selectedId.value
  if (!id) return []
  if (stash.value) return run.runId ? [{ value: 'latest', label: '', runId: run.runId, version: `${runStatus.value?.finishedAt}` }] : []
  if (directPins.value) return [{ value: 'pinned', label: 'Pinned', sources: directPins.value, version: 'pinned' }]
  return runInputs(id).map((view) => ({ ...toDataView(view, id), ...(atPause.value ? { stale: undefined } : {}) }))
})
const shownInput = computed(() => inputViews.value.find(({ value }) => value === inputChoice.value) ?? inputViews.value[0])
const outputViews = computed<DataView[]>(() => {
  const node = selected.value
  if (!node?.data) return []
  if (stash.value) return run.runId
    ? [{ value: 'latest', label: '', runId: run.runId, state: run.nodes.get(node.id), version: '' }] : []
  const ports = pinPorts(node.id)
  const pinned = pinnedSources(node.id, node.data.pinData).sort((a, b) => ports.indexOf(a.port) - ports.indexOf(b.port))
  return [
    ...(pinned.length ? [{ value: 'pinned' as const, label: 'Pinned', sources: pinned, version: 'pinned' }] : []),
    ...dataSources.outputs(node.id).map((view) => toDataView(view, node.id)),
  ]
})
watch([selectedId, detailsOpen, () => inputViews.value.length || outputViews.value.length], ([id, open, found]) => {
  if (id && open && !found) void dataSources.findRecent(id)
})
const inputCount = computed(() => {
  const id = selectedId.value
  if (!id) return
  if (stash.value) return countInput(id)
  if (directPins.value) return directPins.value.reduce((total, source) => total + (source.items?.length ?? 0), 0)
  const view = inputView(id)
  return view && !typeOf(id)?.trigger ? inputItems(view.record, id) : undefined
})
const inputSources = computed(() => (incomingByNode.value.get(selectedId.value ?? '') ?? []).map((edge) => ({
  id: edge.id,
  label: `${nodes.value.find((node) => node.id === edge.source)?.data?.name || edge.source} · ${port(edge.sourceHandle)} → ${port(edge.targetHandle)}`,
})))

function inputWiring(id: string) {
  return JSON.stringify((incomingByNode.value.get(id) ?? []).map((edge) => [
    edge.source, port(edge.sourceHandle), port(edge.targetHandle),
  ]))
}

const canSelectExecution = computed(() => auth.editor && auth.operator && !packageName.value && !packageSnapshot.value)
// The original event stays available while the trigger still emits what the execution recorded.
const replaysExecution = computed(() => {
  const session = debugSession.value
  return !!session && (session.mode === 'reference'
    || (session.mode === 'pinned' && pinOrigin(session.trigger.id) === session.record.id))
})
const sessionChanges = computed(() => debugSession.value ? changedSteps(debugSession.value.record, graphMark.value) : 0)
const sessionKey = () => `wormation:debug-session:${props.id}`

/** Decides whether the execution's trigger output can become a pin. Reads at most 1 MiB. */
async function readTrigger(session: Pick<DebugSession, 'record' | 'trigger'>, type: string, signal: AbortSignal) {
  const { record, trigger } = session
  const data = draftGraph.value.nodes.find(({ id }) => id === trigger.id)?.data
  const inspect = (note: string) => ({ mode: 'inspect' as const, note, pins: undefined })
  if (!data) return inspect('The trigger is no longer in the draft, so it is not pinned.')
  if (data.type !== type) return inspect('The trigger was replaced in the draft, so it is not pinned.')
  if (data.disabled) return inspect('The trigger is disabled, so it is not pinned.')
  const ports = outputPorts(store.resolve(data), data.config, data.settings, data.runtimePorts)
  const counts = record.state?.nodes.find(({ nodeId }) => nodeId === trigger.id)?.itemCounts ?? {}
  if (Object.keys(counts).some((key) => !ports.includes(key))) return inspect('The trigger’s output ports changed, so it is not pinned.')
  try {
    const pins = await capturePins({}, ports, ports, async (key, maxBytes) => counts[key]
      ? (await runClient.getNodePin({ runId: record.id, nodeId: trigger.id, port: key, maxBytes }, { signal })).itemsJson : '[]')
    return hasBinary(pins) ? inspect('The trigger’s data refers to files of the original execution, so it is not pinned.')
      : { mode: 'pinned' as const, note: undefined, pins }
  } catch (error) {
    if (ConnectError.from(error).code !== Code.ResourceExhausted && !(error instanceof RangeError)) throw error
    return { mode: 'reference' as const, note: 'Recorded data, not pinned: the trigger’s output is larger than 1 MiB.', pins: undefined }
  }
}

const nodeName = (id: string) => {
  const data = draftGraph.value.nodes.find((node) => node.id === id)?.data
  return data?.name?.trim() || (data && store.resolve(data)?.displayName) || id
}

/**
 * Attaches a finished execution to the draft: its trigger output becomes a pin and every
 * other node shows its recorded data. Starts nothing. `restore` never removes pins.
 */
async function copyToCanvas(runId: string, restore = false) {
  if (!canSelectExecution.value) {
    notifyError('Could not copy the execution', { message: 'This requires edit and run access to a standalone flow.' })
    return
  }
  executionRequest?.abort()
  const request = new AbortController()
  executionRequest = request
  showExecutions.value = false
  try {
    const response = await runClient.getRun({ runId }, { signal: request.signal })
    if (request.signal.aborted || response.definition?.id !== props.id) return
    const record = toRecord(response)
    const status = record?.state?.run
    if (!record || !status?.finishedAt) {
      notifyError('Could not copy the execution', { message: 'Choose an execution that has finished.' })
      return
    }
    if (status.dataDiscarded) {
      const accepted = await confirm({
        title: 'This execution kept no data',
        message: 'Its node data was discarded, so it cannot be copied to the canvas. You can still open it read-only.',
        confirmLabel: 'Open read-only',
      })
      if (accepted && !request.signal.aborted) await openRun(runId)
      return
    }
    const step = response.definition.nodes.find((node) => status.triggerNodeId
      ? node.id === status.triggerNodeId : store.typeMap.get(node.type)?.trigger)
    if (!step || record.state?.nodes.find(({ nodeId }) => nodeId === step.id)?.status !== 'succeeded') {
      notifyError('Could not copy the execution', { message: 'Its trigger did not finish, so there is no data to show.' })
      return
    }
    const trigger = { id: step.id, name: step.name || store.typeMap.get(step.type)?.displayName || step.id }
    const { mode, note, pins } = await readTrigger({ record, trigger }, step.type, request.signal)
    if (request.signal.aborted) return
    const pinned = draftGraph.value.nodes.filter(({ data }) => data?.pinData)
    const current = debugSession.value
    const ownPin = !!current && pinned.length === 1 && pinned[0]?.id === current.trigger.id
      && pinOrigin(current.trigger.id) === current.record.id
    if (!restore && pinned.length && !ownPin) {
      const accepted = await confirm({
        title: 'Unpin existing data?',
        message: `Pinned data would hide this execution’s data. These nodes will be unpinned: ${pinned.map(({ id }) => nodeName(id)).join(', ')}.`,
        confirmLabel: 'Unpin and copy',
      })
      if (!accepted || request.signal.aborted || !canSelectExecution.value) return
    }
    flushNote()
    if (stash.value) backToEditor()
    if (readonly.value) return
    dataSources.start({ record, trigger, mode, note })
    inputTrigger.value = undefined
    refusals.clear()
    if (!run.active) {
      run.clear()
      partialRun.value = undefined
      debugRun.value = undefined
    }
    const pinData = pins ? validatePins(pins, Object.keys(pins)) : ''
    if (pins) rememberPin(trigger.id, runId, pins)
    if (!restore || (pinData && !pinned.length)) {
      const previous = new Map(pinned.map(({ id, data }) => [id, data?.pinData]))
      nodes.value = nodes.value.map((node) => node.data && (node.data.pinData || (node.id === trigger.id && pinData))
        ? { ...node, data: { ...node.data, pinData: node.id === trigger.id ? pinData : '' } } : node)
      if (pinData) {
        toast.success('Pinned trigger data from this execution. Saving stores it in the flow.', {
          action: { label: 'Undo', onClick: () => restorePins(previous, new Map([[trigger.id, pinData]])) },
        })
      }
    }
    sessionStorage.setItem(sessionKey(), runId)
    await router.replace({ query: { ...route.query, run: undefined, debugExecution: runId } })
    // Keep the current node open while a live run is paused or still executing.
    if (runBusy.value) return
    const failed = record.state.nodes.find(({ nodeId, status }) => status === 'failed'
      && nodes.value.some(({ id, data }) => id === nodeId && data?.type === record.graph.steps.get(nodeId)?.type))
    await openSessionNode(failed?.nodeId ?? trigger.id, !!failed, step.type)
  } catch (error) {
    if (!request.signal.aborted) notifyError('Could not copy the execution', { error })
  } finally {
    if (executionRequest === request) executionRequest = undefined
  }
}

async function openSessionNode(id: string, failed: boolean, triggerType: string) {
  const node = nodes.value.find((candidate) => candidate.id === id)
  if (!node) return
  openNodeDetails(id)
  await nextTick()
  if (selectedId.value !== id) return
  // A manual RSS read can fetch a story even when the run input was empty.
  if (!failed && triggerType === 'trigger.rss') nodePanel.value?.openOutput()
  else nodePanel.value?.openInput()
  centerCanvasOnNode(node)
}

/** Puts previous pins back unless the user has changed the new ones since. */
function restorePins(previous: ReadonlyMap<string, string | undefined>, expected: ReadonlyMap<string, string>) {
  if (readonly.value) return
  if ([...expected].some(([id, pinData]) => (nodes.value.find((node) => node.id === id)?.data?.pinData ?? '') !== pinData)) {
    toast.info('The pinned data changed since. Use Undo in the toolbar.')
    return
  }
  flushNote()
  nodes.value = nodes.value.map((node) => node.data && (previous.has(node.id) || expected.has(node.id))
    ? { ...node, data: { ...node.data, pinData: previous.get(node.id) ?? '' } } : node)
}

function endSession() {
  sessionStorage.removeItem(sessionKey())
  debugSession.value = undefined
  if (route.query.debugExecution !== undefined) void router.replace({ query: { ...route.query, debugExecution: undefined } })
}
onUnmounted(() => sessionStorage.removeItem(sessionKey()))

function exitSession() {
  const session = debugSession.value
  if (!session) return
  const { trigger } = session
  const pinned = !!nodes.value.find(({ id }) => id === trigger.id)?.data?.pinData
  endSession()
  if (pinned) {
    toast.info(`Debugging ended. ${nodeName(trigger.id)} stays pinned.`, {
      action: { label: 'Unpin trigger', onClick: () => unpin([trigger.id]) },
    })
  }
}

const canRunFrom = (id: string) => {
  const session = debugSession.value
  return !!session && !isCacheBody(id) && !stash.value && !runBusy.value && id !== session.trigger.id
    && hasOutput(session.record, graphMark.value, id)
    && !dataSources.outputs(id).find(({ kind }) => kind === 'original')?.stale
}
async function runFrom(id: string) {
  const session = debugSession.value
  if (!session || !canRunFrom(id)) return
  const accepted = await confirm({
    title: `Run from ${nodeName(id)}?`,
    message: 'Reuses its recorded output and the steps before it. Other reachable nodes, including sibling branches, can perform external actions.',
    confirmLabel: 'Run from here',
  })
  if (accepted && debugSession.value === session && canRunFrom(id)) {
    await execute(undefined, undefined, { runId: session.record.id, nodeId: id })
  }
}

function toggleBreakpoint(nodeId: string) {
  if (readonly.value || packageName.value || !auth.operator) return
  const next = new Set(breakpoints.value)
  if (!next.delete(nodeId)) {
    if (next.size >= 50) {
      notifyError('Could not add breakpoint', { message: 'A debug run can have up to 50 breakpoints.' })
      return
    }
    next.add(nodeId)
  }
  breakpoints.value = next
}

const memberTestTriggers = computed(() => nodes.value.flatMap((node) =>
  node.data?.type === 'trigger.subflow' && !node.data.disabled
    ? [{ value: node.id, label: node.data.name ? `${node.data.name} (${node.id})` : node.id }]
    : [],
))
const canTestMember = computed(() => !!packageName.value && loaded.value && !readonly.value
  && !dirty.value && !saving.value && !runBusy.value && !!memberTestTriggers.value.length)

function openMemberTest(triggerNodeId = selectedId.value) {
  if (!canTestMember.value) return
  memberTestTrigger.value = memberTestTriggers.value.find(({ value }) => value === triggerNodeId)?.value
  showMemberTest.value = true
}

// Reasons from the server, for example expired data, until something changes.
const refusals = reactive(new Map<string, string>())
watch(snapshot, () => { if (refusals.size) refusals.clear() })
function testProblem(id: string): { reason: string; fix?: 'unpin' | 'refresh' } | undefined {
  if (isCacheBody(id)) return { reason: 'Run the Cache frame to test this step.' }
  const data = nodes.value.find((node) => node.id === id)?.data
  if (!data) return { reason: 'This node is not in the draft.' }
  if (data.pinData) return { reason: 'Unpin to test this node.', fix: 'unpin' }
  if (typeOf(id)?.trigger) {
    return !packageName.value || (canTestMember.value && memberTestTriggers.value.some(({ value }) => value === id))
      ? undefined : { reason: 'Save the draft to test from this trigger.' }
  }
  if (data.disabled) return { reason: 'Enable this node to test it.' }
  if (id === selectedId.value && directPins.value) {
    return inputCount.value ? undefined : { reason: 'The pinned input has no items.' }
  }
  const view = inputView(id)
  if (!view || (packageName.value && view.record.partial?.nodeId !== id)) {
    return { reason: runStatus.value?.dataDiscarded ? 'The last run discarded its data.' : 'No input is available yet.', fix: 'refresh' }
  }
  if (view.stale) return { reason: view.stale, fix: 'refresh' }
  const refused = refusals.get(`${view.record.id}:${id}`)
  if (refused) return { reason: refused, fix: 'refresh' }
  if (!inputItems(view.record, id)) return { reason: 'The input has no items.', fix: 'refresh' }
  if ([...ancestors(graphMark.value, id)].some((step) => graphMark.value.steps.get(step)?.type === 'core.approval')) {
    return { reason: 'An approval comes before this node. Execute the flow to test it.' }
  }
}
const canTest = (id: string) => !testProblem(id)

async function nodeAction(nodeId: string, action: 'input' | 'test') {
  if (isCacheBody(nodeId)) return
  const changed = !detailsOpen.value || selectedId.value !== nodeId
  if (changed) {
    openNodeDetails(nodeId)
    await nextTick()
  }
  if (action === 'input') nodePanel.value?.openInput()
  if (readonly.value || runBusy.value) return
  if (action === 'test') {
    if (!canTest(nodeId)) return
    if (isPlugin(typeOf(nodeId)) && !await nodePanel.value?.validateForTest()) return
  }
  if (action === 'input' && directPins.value) return
  if (action === 'input' && needsTrigger.value && sampleBlocksLoad.value) return
  const sample = action === 'input' && needsTrigger.value && canLoadSample.value ? triggerSample.value?.id : undefined
  if (packageName.value) {
    if (sample && inputTriggerId.value) {
      await loadMemberSample(nodeId, inputTriggerId.value, sample)
    } else if (action === 'input' && inputTriggers.value.length) {
      memberInputLoad.value = { draft: draft(), nodeId, ...memberSamples.value }
    } else if (action === 'test') {
      if (typeOf(nodeId)?.trigger) openMemberTest(nodeId)
      else await testMemberNode(nodeId)
    }
    return
  }
  if (action === 'input' && !inputTriggerId.value) return
  await execute(nodeId, action, undefined, sample)
}

async function loadMemberSample(nodeId: string, triggerNode: string, sampleId: string) {
  const definition = sampleDraft()
  const wiring = sampleWiring(nodeId)
  starting.value = true
  try {
    const { runId } = await packageClient.testPackageMemberNode({
      target: { packageName: packageName.value, flowId: props.id, triggerNode },
      draft: definition,
      nodeId,
      input: { case: 'load', value: { triggerSampleId: sampleId, environment: memberSamples.value.environment } },
    })
    followNodeRun(runId, definition, nodeId, 'input', { id: sampleId, wiring })
  } catch (error) {
    notifyError('Could not load package node input', { error })
  } finally {
    starting.value = false
  }
}

function followNodeRun(
  runId: string, definition: Flow, nodeId: string, action: 'input' | 'test', sample?: { id: string; wiring: string },
) {
  debugRun.value = { id: runId, names: debugLogNames(definition.nodes, action === 'test' ? nodeId : undefined) }
  partialRun.value = { id: runId, nodeId, action, sample }
  dataSources.started({ id: runId, graph: draftMark(definition), partial: { nodeId, action } })
  void run.watch(runId)
}
function draftMark(definition: Flow) {
  return markFlow(definition, flowZone(definition.settings?.timezone, tenantZone.value).effective)
}

function onMemberInputLoaded(runId: string, trigger: string, items: string, environment: string) {
  const load = memberInputLoad.value
  if (!load) return
  memberSamples.value = { items, environment }
  inputTrigger.value = trigger
  followNodeRun(runId, load.draft, load.nodeId, 'input')
}

async function testMemberNode(nodeId: string) {
  const source = inputView(nodeId)?.record
  const triggerNode = source?.state?.run?.triggerNodeId
  if (!source || !triggerNode) return
  starting.value = true
  try {
    const definition = draft()
    const { runId } = await packageClient.testPackageMemberNode({
      target: { packageName: packageName.value, flowId: props.id, triggerNode },
      draft: definition,
      nodeId,
      input: { case: 'reuseRunId', value: source.id },
    })
    followNodeRun(runId, definition, nodeId, 'test')
  } catch (err) {
    showConfigFailure(err)
    notifyError('Could not test this node', { error: err })
  } finally {
    starting.value = false
  }
}

async function executeFlow() {
  const session = debugSession.value
  if (!session) return execute()
  const { trigger } = session
  const from = nodes.value.some(({ id }) => id === trigger.id) ? trigger.id : undefined
  if (!replaysExecution.value) return execute(undefined, undefined, undefined, undefined, from)
  if (await execute(undefined, undefined, { runId: session.record.id, nodeId: trigger.id }) !== 'refused') return
  if (session.mode !== 'pinned') return
  const accepted = await confirm({
    title: 'Could not reuse the original event',
    message: `${refusals.get(`${session.record.id}:${trigger.id}`) ?? 'The execution is no longer compatible.'} You can run the flow with the pinned trigger data. $run.input then comes from Run input.`,
    confirmLabel: 'Run with pinned data only',
  })
  if (accepted && debugSession.value === session) await execute(undefined, undefined, undefined, undefined, from)
}

async function execute(
  targetNodeId?: string,
  action?: 'input' | 'test',
  replay?: { runId: string; nodeId: string },
  sampleId?: string,
  from?: string,
): Promise<'refused' | undefined> {
  if (packageName.value) {
    if (!targetNodeId) openMemberTest()
    return
  }
  const reuse = action === 'test' && !typeOf(targetNodeId)?.trigger
  const pinnedInput = reuse && !!directPins.value && targetNodeId === selectedId.value
  const source = reuse && !pinnedInput && targetNodeId ? inputView(targetNodeId)?.record : undefined
  if (reuse && !pinnedInput && !source) return
  const historical = replay ? { ...replay, mode: HistoricalRunMode.REUSE_OUTPUT }
    : source && !source.editor && targetNodeId
      ? { runId: source.id, nodeId: targetNodeId, mode: HistoricalRunMode.TEST_NODE } : undefined
  const planned = action === 'input' && !needsTrigger.value
  const needsInput = !sampleId && !reuse && !replay && !planned
  if (!auth.operator || stash.value || (readonly.value && (targetNodeId || reuse)) || runBusy.value) return
  if (inputError.value && needsInput) {
    runAfterInputEdit.value = async () => { await execute(targetNodeId, action, undefined, undefined, from) }
    showInput.value = true
    return
  }
  starting.value = true
  try {
    if (!sampleId) localStorage.setItem(inputKey(), runInput.value)
    const selectedTrigger = typeOf(selectedId.value)?.trigger ? selectedId.value : undefined
    const definition = draft()
    if (!dirty.value && savedPositions.size) {
      for (const node of definition.nodes) {
        const position = savedPositions.get(node.id)
        if (position) Object.assign(node, position)
      }
    }
    const sample = sampleId && targetNodeId ? { id: sampleId, wiring: sampleWiring(targetNodeId) } : undefined
    const names = debugLogNames(definition.nodes, reuse ? targetNodeId : undefined)
    const { runId } = await runClient.startRun({
      flowId: props.id,
      inputJson: needsInput ? runInput.value : undefined,
      triggerSampleId: sampleId,
      draft: auth.editor ? definition : undefined,
      triggerNodeId: historical ? undefined : action === 'input' || pinnedInput ? inputTriggerId.value
        : source ? source.state?.run?.triggerNodeId
          : typeOf(targetNodeId)?.trigger ? targetNodeId : from ?? selectedTrigger,
      targetNodeId: historical ? undefined : targetNodeId,
      reuseRunId: historical ? undefined : source?.id,
      pinnedInput,
      stopBeforeTarget: action === 'input',
      historicalSource: historical,
      breakpointNodeIds: auth.editor && !pinnedInput && (!action || (action === 'test' && honorBreakpoints.value))
        ? markedNodeIds.value : [],
    })
    refusals.clear()
    debugRun.value = { id: runId, names }
    partialRun.value = targetNodeId && action ? { id: runId, nodeId: targetNodeId, action, sample } : undefined
    dataSources.started({
      id: runId, graph: draftMark(definition),
      partial: targetNodeId && action ? { nodeId: targetNodeId, action } : undefined,
    })
    void run.watch(runId)
  } catch (err) {
    const refused = historical ?? (source && targetNodeId ? { runId: source.id, nodeId: targetNodeId } : undefined)
    if (!showConfigFailure(err) && refused && [Code.FailedPrecondition, Code.InvalidArgument, Code.NotFound].includes(ConnectError.from(err).code)) {
      refusals.set(`${refused.runId}:${refused.nodeId}`, sentence(errorMessage(err)))
      if (replay && debugSession.value?.mode === 'pinned' && replay.nodeId === debugSession.value.trigger.id) return 'refused'
    }
    notifyError('Could not start the flow', { error: err })
  } finally {
    starting.value = false
  }
}
function sentence(text: string) {
  return `${text.charAt(0).toUpperCase()}${text.slice(1).replace(/\.$/, '')}.`
}

function executeWithEditedInput() {
  const start: () => Promise<unknown> = runAfterInputEdit.value ?? executeFlow
  runAfterInputEdit.value = undefined
  showInput.value = false
  void start()
}

function updateNodePresentation(patch: Partial<Pick<NodeData, 'name' | 'pinData' | 'description'>>) {
  if (readonly.value || !selectedId.value) return
  if (patch.pinData && boundLoop(selectedId.value)) {
    toast.info('Pin the seed before the loop instead of the pagination source.')
    return
  }
  nodes.value = nodes.value.map((node) => node.id === selectedId.value && node.data
    ? { ...node, data: { ...node.data, ...patch } } : node)
}

const managedId = ref<string>()
const managed = computed(() => nodes.value.find(n => n.id === managedId.value))
function pinPorts(id: string) {
  if (boundLoop(id) || kindOf(id) === CACHE || isCacheBody(id)) return []
  const data = nodes.value.find(n => n.id === id)?.data
  if (!data || readonly.value || auth.tenantContextStale || ['core.approval', 'core.loop', 'core.note'].includes(data.type)) return []
  return outputPorts(typeOf(id), data.config, data.settings, data.runtimePorts)
}
function setPins(id: string, pins: Pins) {
  const ports = pinPorts(id)
  if (!ports.length) return
  const pinData = validatePins(pins, ports)
  flushNote()
  nodes.value = nodes.value.map(n => n.id === id && n.data ? { ...n, data: { ...n.data, pinData } } : n)
}
function unpin(ids: string[]) {
  if (readonly.value) return
  const previous = new Map(nodes.value.filter(({ id, data }) => ids.includes(id) && data?.pinData).map(({ id, data }) => [id, data?.pinData]))
  if (!previous.size) return
  flushNote()
  nodes.value = nodes.value.map((node) => previous.has(node.id) && node.data
    ? { ...node, data: { ...node.data, pinData: '' } } : node)
  const [only] = previous.keys()
  toast.success(previous.size === 1 && only ? `Unpinned ${nodeName(only)}` : `Unpinned ${previous.size} nodes`, {
    action: { label: 'Undo', onClick: () => restorePins(previous, new Map([...previous.keys()].map((id) => [id, '']))) },
  })
}
const pinnedNodes = computed(() => readonly.value ? [] : nodes.value.filter(({ data }) => data?.pinData && !data.disabled)
  .map(({ id }) => ({ id, name: nodeName(id) })))

async function capture(id: string, runId: string, port?: string) {
  const data = nodes.value.find((node) => node.id === id)?.data
  const ports = pinPorts(id)
  const record = dataSources.find(runId)
  if (!data || !ports.length) return
  // Edits elsewhere do not affect a capture. A change of this node does.
  const valid = () => {
    const now = nodes.value.find((node) => node.id === id)?.data
    return now?.type === data.type && (now.pinData ?? '') === (data.pinData ?? '')
      && pinPorts(id).join() === ports.join() && !readonly.value && !auth.tenantContextStale
  }
  try {
    const state = record?.state?.nodes.find(({ nodeId }) => nodeId === id)
    if (!record || !state || !hasOutput(record, graphMark.value, id)
      || Object.keys(state.itemCounts).some((key) => !ports.includes(key))) {
      throw Error('The recorded output is unavailable or the output ports have changed.')
    }
    const next = await capturePins(port ? readPins(data.pinData) : {}, ports, port ? [port] : ports, async (key, maxBytes) => {
      if (!valid()) throw Error('The node changed while its output was loading.')
      return state.itemCounts[key] ? (await runClient.getNodePin({ runId, nodeId: id, port: key, maxBytes })).itemsJson : '[]'
    })
    if (!valid()) throw Error('The node changed while its output was loading.')
    if (boundLoop(id)) throw Error('Pin the seed before the loop instead of the pagination source.')
    const previous = new Map([[id, data.pinData]])
    rememberPin(id, runId, next)
    setPins(id, next)
    toast.success(`Pinned ${port ? `${nodeName(id)} · ${port}` : nodeName(id)}`, {
      description: record.state?.run?.mode === 'manual' ? undefined
        : 'These items come from an automatic execution. Saving stores them in the flow.',
      action: { label: 'Undo', onClick: () => restorePins(previous, new Map([[id, validatePins(next, ports)]])) },
    })
  } catch (error) {
    notifyError('Could not pin output', { error })
  }
}

provide(pinActions, {
  ports: pinPorts,
  pinned: (id) => !!nodes.value.find((node) => node.id === id)?.data?.pinData,
  edit: (id) => { if (pinPorts(id).length) managedId.value = id },
  show: (id) => void inspectOutput(id),
  unpin: (id) => unpin([id]),
  capture,
})
function pinFromMenu(id: string) {
  if (nodes.value.find((node) => node.id === id)?.data?.pinData) return unpin([id])
  const runId = dataSources.outputs(id).find(({ record }) => hasOutput(record, graphMark.value, id))?.record.id
  if (runId) void capture(id, runId)
}
function pinState(id: string) {
  if (!pinPorts(id).length) return
  if (nodes.value.find((node) => node.id === id)?.data?.pinData) return 'pinned'
  return dataSources.outputs(id).some(({ record }) => hasOutput(record, graphMark.value, id)) ? 'available' : undefined
}

async function stop() {
  try {
    await run.cancel()
  } catch (err) {
    notifyError('Could not stop the flow', { error: err })
  }
}

async function openRun(runId: string, mode: 'inspect' | 'test' | 'approval' = 'inspect', focusNodeId?: string) {
  if (!auth.operator) return
  executionRequest?.abort()
  const request = new AbortController()
  executionRequest = request
  showExecutions.value = false
  try {
    const res = await runClient.getRun({ runId }, { signal: request.signal })
    if (request.signal.aborted) return
    if (!res.definition || res.definition.id !== props.id ||
      (mode === 'approval' && !res.definition.nodes.some(n => n.id === focusNodeId && n.type === 'core.approval'))) {
      if (mode === 'approval') loadError.value = 'The requested Approval is unavailable in this execution snapshot.'
      return
    }
    clearConnectionActions()
    nodeMenu.value = undefined
    if (!stash.value) {
      parkedDebugRun.value = debugRun.value
      stash.value = { nodes: nodes.value, edges: edges.value }
    }
    executionZone.value = res.definition.settings?.timezone ?? 'UTC'
    ;({ nodes: nodes.value, edges: edges.value } = toGraph(res.definition))
    selectedId.value = undefined
    debugRun.value = mode === 'test' ? { id: runId, names: debugLogNames(res.definition.nodes) } : undefined
    if (mode !== 'test') showDebug.value = false
    if (res.state?.run && ['queued', 'running', 'waiting'].includes(res.state.run.status)) void run.watch(runId)
    else run.show(runId, res.state)
    if (focusNodeId) {
      // Vue Flow's selection API writes its current canvas back through v-model.
      // Wait until it has received the run graph before selecting a snapshot node.
      await nextTick()
      if (request.signal.aborted || run.runId !== runId || !stash.value) return
      openNodeDetails(focusNodeId)
    }
    setTimeout(() => {
      if (run.runId === runId && !selectedId.value) void fitView(FIT_VIEW_OPTIONS)
    }, 50)
  } catch (err) {
    if (!request.signal.aborted) {
      if (mode === 'approval') loadError.value = `Could not open this execution: ${errorMessage(err)}`
      else notifyError('Could not open execution', { error: err })
    }
  } finally {
    if (executionRequest === request) executionRequest = undefined
  }
}

function backToEditor() {
  if (!stash.value) return
  executionRequest?.abort()
  nodeMenu.value = undefined
  ;({ nodes: nodes.value, edges: edges.value } = stash.value)
  stash.value = undefined
  executionZone.value = undefined
  selectedId.value = undefined
  debugRun.value = parkedDebugRun.value
  parkedDebugRun.value = undefined
  // Return to the newest editor run, which may still be active.
  const latest = dataSources.editorRuns.value[0]
  if (!latest) run.clear()
  else if (!latest.state || isActive(latest.state)) void run.watch(latest.id)
  else run.show(latest.id, latest.state)
}

function onRunDeleted(id: string) {
  if (dataSources.remove(id)) {
    endSession()
    toast.info('The debugged execution was deleted.')
  }
  if (run.runId !== id) return
  if (readonly.value) backToEditor()
  else run.clear()
}

const runStatus = computed(() => run.state?.run)

const sampleSource = computed<SampleTrigger | undefined>((previous) => {
  if (readonly.value || !auth.operator) return
  const id = typeOf(selectedId.value)?.trigger ? selectedId.value : inputTriggerId.value
  const node = nodes.value.find((node) => node.id === id)
  const type = typeOf(id)
  if (!node?.data || node.data.disabled || !type?.triggerInput) return
  const { type: kind, config, name, pinData } = node.data
  const label = name || type.displayName
  const pinned = !!pinData
  // Keep expression completions open when edits elsewhere leave the trigger unchanged.
  if (previous?.id === node.id && previous.kind === kind && previous.config === config
    && previous.label === label && previous.contract === type.triggerInput && previous.pinned === pinned) return previous
  return {
    id: node.id, kind, label, contract: type.triggerInput, config, pinned, behaviorVersion: type.behaviorVersion,
  }
})

function sampleDraft() {
  const definition = draft()
  if (packageName.value) {
    definition.settings = create(FlowSettingsSchema, { environment: memberSamples.value.environment, timezone: timezone.value.preference })
  }
  return definition
}

function sampleScopeKey(id: string) {
  const node = nodes.value.find((node) => node.id === id)
  if (!node?.data || node.data.disabled || readonly.value) return
  const environment = packageName.value ? memberSamples.value.environment : flowSettings.value.environment
  return JSON.stringify([props.id, node.id, node.data.type, node.data.behaviorVersion, node.data.config, environment, timezone.value.effective])
}

function sampleWiring(target: string) {
  const ancestors = new Set([target])
  const pending = [target]
  for (const id of pending) {
    for (const edge of incomingByNode.value.get(id) ?? []) {
      if (!ancestors.has(edge.source)) {
        ancestors.add(edge.source)
        pending.push(edge.source)
      }
    }
  }
  return JSON.stringify([...ancestors].sort().map((id) => [id, inputWiring(id)]))
}

const {
  sample: triggerSample, webhookPath: sampleWebhookPath, busy: sampleBusy, error: sampleError,
  editing: sampleEditing, example: sampleExample, fields: triggerFields, canLoad: canLoadSample,
  prepare: prepareSample, clear: clearSample, edit: editSample,
} = useTriggerSamples(sampleDraft, sampleSource, sampleScopeKey)
function prepareSelectedSample(action: SampleAction) {
  if (sampleSource.value) inputTrigger.value = sampleSource.value.id
  return prepareSample(action)
}

const sampleBlocksLoad = computed(() => !!sampleSource.value
  && (sampleSource.value.pinned || sampleBusy.value || !!triggerSample.value || sampleEditing.value || !!sampleError.value)
  && !canLoadSample.value)
const staleSampleRun = computed(() => {
  const partial = partialRun.value
  if (!partial || partial.action !== 'input' || partial.id !== run.runId) return false
  if (!partial.sample) return !!triggerSample.value || sampleEditing.value
  return partial.sample.id !== triggerSample.value?.id || !canLoadSample.value
    || partial.sample.wiring !== sampleWiring(partial.nodeId)
    || inputTriggerId.value !== runStatus.value?.triggerNodeId
})
const paused = computed(() => runStatus.value?.breakpoint)
const pausedNodeName = computed(() => {
  const node = nodes.value.find((node) => node.id === paused.value?.nodeId)
  return node?.data?.name || typeOf(node?.id)?.displayName || paused.value?.nodeId
})
watch(() => paused.value?.id, async (id) => {
  const nodeId = paused.value?.nodeId
  if (!id || !nodeId) return
  openNodeDetails(nodeId)
  await nextTick()
  if (paused.value?.id === id && selectedId.value === nodeId) nodePanel.value?.openInput()
})

async function continueRun() {
  const pause = paused.value
  const runId = run.runId
  if (!runId || !pause || continuing.value) return
  continuing.value = true
  try {
    await runClient.continueRun({ runId, pauseId: pause.id })
  } catch (error) {
    notifyError('Could not continue the execution', { error })
  } finally {
    continuing.value = false
  }
}
const runFailure = computed(() => {
  if (runStatus.value?.status !== 'failed') return undefined
  const failure = failedNode(run.state)
  const node = failure && nodes.value.find((candidate) => candidate.id === failure.nodeId && candidate.data)
  const name = node?.data?.name?.trim() || (node && (typeOf(node.id)?.displayName || node.id))
  return {
    title: name ? `Execution failed at ${name}` : 'Execution failed',
    message: node && failure?.error.trim() ? failure.error : runStatus.value.error,
    details: [
      { label: 'Run ID', value: runStatus.value.id },
      { label: 'Failed node', value: name || failure?.nodeId || '' },
    ].filter(({ value }) => value),
    node,
  }
})
watch(() => runStatus.value?.finishedAt, (finished) => {
  const test = partialRun.value
  if (!finished || test?.action !== 'test' || test.id !== run.runId || test.nodeId !== selectedId.value) return
  if (runStatus.value?.status === 'failed') nodePanel.value?.focusError()
  else nodePanel.value?.openOutput(undefined, true)
}, { flush: 'post' })
const inboxReturn = computed(() => route.query.request && route.query.approvalNode ? {
  name: 'approvals', query: {
    request: route.query.request, offset: route.query.offset, run: route.query.filtered ? route.query.run : undefined,
  },
} : undefined)
const approvalRoutes = computed(() => {
  const node = selected.value
  if (!stash.value || node?.data?.type !== 'core.approval') return []
  return outputPorts(typeOf(node.id), node.data.config).map(key => ({
    key,
    targets: [...new Set(edges.value.filter(e => e.source === node.id && port(e.sourceHandle) === key).map(e => e.target))],
  }))
})

async function openExecutionFromRoute() {
  if (!loaded.value || route.params.id !== props.id) return
  const { debugExecution, run: id } = route.query
  if (typeof debugExecution === 'string') {
    if (debugSession.value?.record.id === debugExecution) return
    await copyToCanvas(debugExecution, sessionStorage.getItem(sessionKey()) === debugExecution)
    if (route.params.id === props.id && route.query.debugExecution === debugExecution
      && debugSession.value?.record.id !== debugExecution) {
      await router.replace({ query: { ...route.query, debugExecution: undefined } })
    }
    return
  }
  if (typeof id === 'string' && inboxReturn.value && typeof route.query.approvalNode === 'string') {
    await openRun(id, 'approval', route.query.approvalNode)
  } else if (typeof id === 'string' && id !== run.runId) await openRun(id)
  else executionRequest?.abort()
}
watch([() => route.query.run, () => route.query.debugExecution, () => route.query.approvalNode], openExecutionFromRoute)

async function exportJson() {
  try {
    flushNote()
    await downloadFlow(draft())
    if (unsaved.value) toast.success('Exported with unsaved changes')
  } catch (error) {
    notifyError('Could not export the flow', { error })
  }
}

// Secondary actions live in the More menu by default. The Quick menu offers the same ones.
interface MenuAction extends Omit<RowAction, 'disabled' | 'checked'> {
  id: string
  group: string
  shown: () => boolean
  blocked?: () => boolean
}
const menuActions: MenuAction[] = [
  {
    id: 'run-input', group: 'run', label: 'Run input…', icon: FileJson,
    shown: () => !readonly.value && !packageName.value,
    run: () => { runAfterInputEdit.value = undefined; showInput.value = true },
  },
  {
    id: 'canvas-search', group: 'canvas', label: 'Search canvas', icon: Search,
    shortcut: { label: 'Ctrl/⌘+Shift+F', keys: 'Control+Shift+F Meta+Shift+F' },
    shown: () => true, blocked: () => !loaded.value, run: openCanvasSearch,
  },
  {
    id: 'version-history', group: 'flow', label: 'Version history', icon: FileClock,
    shown: () => !stash.value, blocked: () => !loaded.value || saving.value, run: () => openVersions('history'),
  },
  {
    id: 'flow-settings', group: 'flow', label: 'Flow settings', icon: Settings,
    shown: () => !readonly.value, blocked: () => !loaded.value, run: () => openSettings(),
  },
  {
    id: 'view-retention', group: 'flow', label: 'View retention and time zone', icon: Settings,
    shown: () => readonly.value && !packageName.value, blocked: () => !loaded.value, run: () => openSettings(),
  },
  {
    id: 'export-json', group: 'flow', label: 'Export JSON', icon: Download,
    shown: () => !stash.value && !packageName.value, blocked: () => !loaded.value, run: exportJson,
  },
]
const moreOpen = ref(false)
const moreActions = computed<RowAction[]>(() => [
  ...menuActions.filter(({ shown }) => shown()).map((action) => ({ ...action, disabled: action.blocked?.() })),
  ...(readonly.value ? [] : [{
    group: 'draft', label: 'Autosave draft', icon: CloudUpload, checked: autosave.value,
    description: 'Shares drafts with collaborators and adds to version history. Publishing stays manual.',
    run: () => { autosave.value = !autosave.value },
  }]),
])

registerQuickActions('Flow editor actions', [
  ...menuActions.map(({ id, label, shown, blocked, run }) => ({
    id, label: label.replace('…', ''), available: () => loaded.value && shown() && !blocked?.(), run,
  })),
  { id: 'executions', label: 'Executions', available: () => loaded.value && auth.operator, run: () => { showExecutions.value = true } },
  { id: 'save-draft', label: 'Save draft', available: () => canSaveDraft.value, run: save },
  { id: 'add-node', label: 'Add node', available: () => loaded.value && !readonly.value, run: async () => { await palette.value?.focusSearch() } },
  ...layouts.map(({ axis, label }) => ({
    id: `align-${axis}`, label: `Align nodes: ${label}`, available: () => canAlign.value, run: () => alignNodes(axis),
  })),
  {
    id: 'execute', label: 'Execute',
    available: () => loaded.value && !readonly.value && !packageName.value && auth.operator && !stash.value
      && !runBusy.value,
    run: async () => { await executeFlow() },
  },
  {
    id: 'execute-saved', label: 'Execute saved flow',
    available: () => loaded.value && auth.operator && !auth.editor && !stash.value && !packageName.value && !archivedAt.value && !runBusy.value,
    run: () => execute(),
  },
  { id: 'test-flow', label: 'Test flow', available: () => !readonly.value && !!packageName.value && canTestMember.value, run: () => openMemberTest() },
])

function clearEditor() {
  settingsSave++
  batching.value = false
  showSettings.value = false
  loaded.value = false
  nodes.value = []
  edges.value = []
  stash.value = undefined
  name.value = ''
  flowSettings.value = create(FlowSettingsSchema)
  executionZone.value = undefined
  savedSnapshot.value = ''
  dataSources.clear()
  history.reset()
  loadError.value = 'Draft access ended. Reopen this flow to continue.'
}
watch(() => [auth.user?.id, auth.user?.tenantId, auth.tenantContextStale] as const, () => {
  if (loaded.value) clearEditor()
})

const buffered = computed(() => detailsOpen.value || showSettings.value || assistantOpen.value
  || showVersions.value || dragging.value || !!resizing.value || batching.value || applyingHistory.value
  || connection.value.inProgress || archivingFlow.value || runBusy.value || extracting.value)
const sync = useDraftSync({
  context: () => loaded.value && props.id && auth.user?.tenantId && !auth.tenantContextStale
    && !auth.switchingTenant && !stash.value && !archivedAt.value && !packageSnapshot.value
    ? { id: props.id, tenant: auth.user.tenantId, user: auth.user.id } : undefined,
  base: draftVersion, saved: savedSnapshot, saving, snapshot, draft,
  persisted(flow) {
    const graph = toGraph(flow)
    return JSON.stringify({ name: flow.name, settings: flow.settings ?? create(FlowSettingsSchema), ...fromGraph(graph.nodes, graph.edges) })
  },
  readonly: () => readonly.value,
  blocked: () => buffered.value,
  validate: validateDraft,
  acknowledge: updateVersionState,
  badges(active, published) {
    enabled.value = active
    publishedVersion.value = published
  },
  replace(flow) {
    const selected = selectedId.value
    const selection = new Set(nodes.value.filter(node => node.selected).map(node => node.id))
    history.reset()
    applySavedFlow(flow)
    for (const node of nodes.value) node.selected = selection.has(node.id)
    if (nodes.value.some(node => node.id === selected)) selectedId.value = selected
    recordHistory()
  },
  success: () => toast.success('Saved'),
  failure: saveFailure,
  clear: clearEditor,
})
const { autosave, notice, latest, stale, canWrite, paused: pauseReason, warning, stopped, comparing, fetching } = sync
watch(extractionBlocked, blocked => { if (blocked) finishReview() })
watch(() => notice.value?.tenantTimezone, zone => { watchedTenantZone.value = zone ?? '' })
const zoneChanged = computed(() => timezone.value.preference === 'tenant'
  && notice.value?.publishedVersion === publishedVersion.value
  && !!notice.value.publishedTimezone && notice.value.publishedTimezone !== timezone.value.effective)
const canSaveDraft = computed(() => canWrite.value && dirty.value && !saving.value && !archivingFlow.value)
const changes = computed(() => comparing.value ? draftDiff(draft(), comparing.value) : [])

const branchOrder = computed(() => {
  if (!detailsOpen.value || !selected.value || stash.value) return
  return outputOrder(selected.value, edges.value, canvasNodes.value, incomingByNode.value)
})
const branchNumbers = computed(() => {
  const order = branchOrder.value
  if (!nodePanel.value?.parametersActive || !order || order.repeated) return
  return new Map(order.rows.map((row, i) => [row.id, i + 1]))
})
const canReorder = computed(() => canWrite.value && !paused.value && !applyingHistory.value
  && !batching.value && !dragging.value && !resizing.value && !extracting.value)

function reorderBranches(order: OutputOrder, targets: string[]) {
  // A drag may outlive the selected source or the revision it started on.
  if (!canReorder.value || !nodePanel.value?.parametersActive || order !== branchOrder.value) return
  const result = reorderOutputs(edges.value, order, targets)
  if (!result) return
  if (result.error) {
    toast.error(result.error)
    return
  }
  if (result.edges) {
    flushNote()
    edges.value = result.edges
  }
}

watch(stale, value => { if (value) showVersions.value = false })
async function reloadLatest() {
  if (await confirm({ title: 'Reload latest draft?', message: 'Discard your local changes and load the saved draft?', confirmLabel: 'Discard and reload' })) {
    await sync.refresh('discard')
  }
}
async function copyLocal() {
  try {
    await navigator.clipboard.writeText(toJsonString(FlowSchema, draft()))
    toast.success('Local draft copied')
  } catch {
    toast.error('Clipboard unavailable. Allow clipboard access and retry.')
  }
}
</script>

<template>
  <div
    v-if="loadError"
    class="space-y-3 p-8"
  >
    <Alert variant="destructive">
      <TriangleAlert />
      <AlertDescription>{{ loadError }}</AlertDescription>
    </Alert>
    <RouterLink
      v-if="inboxReturn"
      :to="inboxReturn"
      class="text-primary-text underline"
    >
      Back to Approvals
    </RouterLink>
    <FlowBreadcrumbs
      :id="id"
      name="Flow unavailable"
    />
  </div>
  <div
    v-else
    class="workspace"
    :class="{ 'with-panel': selected, readonly }"
  >
    <FlowBreadcrumbs
      :id="id"
      :name="name.trim() || (loaded ? 'Untitled flow' : 'Flow editor')"
      :folder-id="folderId"
      :folders="folders"
      class="col-span-full border-b"
    />
    <div class="col-span-full flex h-11 min-w-0 border-b">
      <div class="min-w-0 flex-1 overflow-x-auto [scrollbar-width:thin]">
        <div class="flex h-full w-max min-w-full items-center gap-2 whitespace-nowrap px-3 md:px-5">
          <FlowIcon
            v-if="loaded"
            :icon="icon"
          />
          <Input
            v-model="name"
            class="h-8 w-64 font-semibold"
            :disabled="readonly"
            aria-label="Flow name"
          />
          <label
            v-if="!packageName"
            :title="publishedVersion ? `Triggers use version ${publishedVersion}` : 'Publish a version before activating'"
            class="flex items-center gap-1.5 text-sm"
          >
            <Switch
              :model-value="enabled"
              :disabled="readonly || activating || publishedVersion === 0n"
              @update:model-value="setActive"
            /> Active
          </label>
          <span
            v-if="!packageName && loaded && (draftVersion !== publishedVersion || zoneChanged)"
            class="text-xs text-muted-foreground"
          >
            {{ zoneChanged ? 'Unpublished time zone change' : 'Unpublished changes' }}
          </span>
          <RouterLink
            v-if="packageName"
            :to="packageSnapshot ? { name: 'library', query: { search: packageName, hideUnused: route.query.hideUnused } } : { name: 'package-draft', params: { name: packageName }, query: packageEditQuery(route.query) }"
            class="text-xs text-primary-text hover:underline"
          >{{ packageSnapshot ? 'Package snapshot' : 'Package draft' }}: {{ packageName }}</RouterLink>
          <Button
            v-if="packageSnapshot && auth.editor && typeof route.query.draftMember === 'string'"
            as-child
            size="sm"
            variant="outline"
          >
            <RouterLink :to="{ name: 'flow', params: { id: route.query.draftMember }, query: packageEditQuery(route.query) }">
              Back to draft member
            </RouterLink>
          </Button>
          <Button
            v-if="packageName && !readonly"
            as-child
            variant="outline"
            size="sm"
          >
            <RouterLink :to="{ name: 'package-draft', params: { name: packageName }, query: { test: id, ...packageEditQuery(route.query) } }">
              <ArrowLeft /> Back to package draft
            </RouterLink>
          </Button>
          <span class="flex-1" />
          <template v-if="runStatus">
            <StatusBadge :status="runStatus.status" />
            <span
              v-if="runStatus.packageDeployment"
              class="text-xs text-muted-foreground"
            >{{ runStatus.packageDeployment }}</span>
            <span
              v-else-if="runStatus.flowVersion"
              class="text-xs text-muted-foreground"
            >Version {{ runStatus.flowVersion }}</span>
            <RouterLink
              v-if="readonly && inboxReturn"
              :to="inboxReturn"
              class="text-xs text-primary-text underline"
            >Back to Approvals</RouterLink>
            <RouterLink
              v-if="runStatus.parentRunId && runStatus.parentFlowId"
              :to="{ name: 'flow', params: { id: runStatus.parentFlowId }, query: { run: runStatus.parentRunId } }"
              class="text-xs text-primary-text hover:underline"
            >Called by {{ runStatus.parentNodeId }}</RouterLink>
          </template>
          <div
            v-if="!readonly"
            class="flex"
            role="group"
            aria-label="Canvas history"
          >
            <Button
              title="Undo (Ctrl/⌘+Z)"
              aria-label="Undo"
              aria-keyshortcuts="Control+Z Meta+Z"
              variant="ghost"
              size="icon-sm"
              :disabled="!history.canUndo"
              @click="restoreHistory('undo')"
            >
              <Undo2 />
            </Button>
            <Button
              title="Redo (Ctrl/⌘+Shift+Z)"
              aria-label="Redo"
              aria-keyshortcuts="Control+Shift+Z Meta+Shift+Z Control+Y Meta+Y"
              variant="ghost"
              size="icon-sm"
              :disabled="!history.canRedo"
              @click="restoreHistory('redo')"
            >
              <Redo2 />
            </Button>
          </div>
          <Button
            v-if="auth.operator && run.active"
            variant="destructive"
            size="sm"
            @click="stop"
          >
            <Square /> Stop
          </Button>
          <Button
            v-if="auth.operator"
            title="Executions"
            variant="ghost"
            size="icon-sm"
            aria-label="Executions"
            @click="showExecutions = true"
          >
            <History />
          </Button>
          <Button
            v-if="pluginUpgradeCount"
            variant="outline"
            size="sm"
            :disabled="!!paused || runBusy || saving || !canWrite"
            @click="upgradeSelection = {}"
          >
            Review plugin upgrades ({{ pluginUpgradeCount }})
          </Button>
          <template v-if="!readonly">
            <PinnedNodes
              v-if="!packageName && pinnedNodes.length"
              :nodes="pinnedNodes"
              @open="inspectOutput"
              @unpin="unpin"
            />
            <Button
              v-if="!packageName"
              :title="replaysExecution ? 'Execute with this execution’s trigger data (Ctrl/⌘+Enter)' : 'Execute the draft (Ctrl/⌘+Enter)'"
              size="sm"
              :disabled="!loaded || runBusy"
              @click="executeFlow"
            >
              <Play /> Execute
            </Button>
            <Button
              v-if="packageName"
              :title="dirty ? 'Save the draft before testing' : 'Test the saved flow from a Sub-flow trigger'"
              :disabled="!canTestMember"
              size="sm"
              @click="openMemberTest()"
            >
              <Play /> Test flow
            </Button>
            <span
              v-if="packageName && dirty"
              class="text-xs text-muted-foreground"
            >Save the draft to test this flow.</span>
            <Button
              title="Ctrl/⌘+S"
              variant="secondary"
              size="sm"
              :disabled="!canSaveDraft"
              @click="save"
            >
              <Save /> {{ dirty ? 'Save draft*' : 'Save draft' }}
            </Button>
            <Button
              v-if="!packageName"
              variant="secondary"
              size="sm"
              :disabled="!canWrite || saving || dirty || (draftVersion === publishedVersion && !zoneChanged)"
              @click="openVersions('publish')"
            >
              Publish
            </Button>
          </template>
          <Button
            v-if="auth.operator && !auth.editor && !stash && !packageName && !archivedAt"
            size="sm"
            :disabled="!loaded || runBusy"
            @click="execute()"
          >
            <Play /> Execute saved flow
          </Button>
        </div>
      </div>
      <div class="flex shrink-0 items-center border-s px-2">
        <FlowRowMenu
          v-model:open="moreOpen"
          label="More flow actions"
          :actions="moreActions"
          toolbar
        />
      </div>
    </div>

    <div class="col-span-full min-w-0">
      <div
        v-if="loaded && !stash && !archivedAt && !packageSnapshot"
        class="flex flex-wrap items-center gap-x-4 gap-y-1 border-b bg-muted/30 px-4 py-1 text-xs text-muted-foreground"
      >
        <span
          v-if="!readonly || pauseReason"
          role="status"
        >{{ saving ? 'Saving…' : pauseReason ? `Paused · ${pauseReason}` : dirty ? 'Unsaved changes' : 'Saved' }}</span>
        <span v-if="autosave && !readonly">Autosave on</span>
        <span v-if="warning">{{ warning }}</span>
        <span
          v-if="notice?.viewers.length"
          class="flex flex-wrap items-center gap-1"
        >
          Viewing:
          <span
            v-for="(viewer, i) of notice.viewers"
            :key="i"
            class="inline-flex max-w-48 items-center gap-1"
          >
            <b class="rounded-full bg-secondary px-1.5 py-0.5 text-secondary-foreground">{{ viewer.split(/\s+/).slice(0, 2).map(word => word[0]).join('').toUpperCase() }}</b>
            <span class="truncate">{{ viewer }}</span>
          </span>
          <span v-if="notice.additionalViewers">+{{ notice.additionalViewers }}</span>
        </span>
        <template v-if="stale && !stopped">
          <strong class="text-foreground">Draft v{{ latest }} saved{{ notice?.draftVersion === latest && notice.author ? ` by ${notice.author}` : '' }}</strong>
          <button
            class="underline"
            :disabled="fetching || saving"
            @click="sync.refresh('compare')"
          >
            Compare
          </button>
          <button
            class="underline disabled:opacity-50"
            :disabled="fetching || saving || buffered"
            @click="reloadLatest"
          >
            Reload latest
          </button>
          <span v-if="buffered">Finish editing or close the open panel before reloading.</span>
        </template>
        <button
          v-if="stale || stopped"
          class="underline"
          title="Copies the entire local draft, including configuration and pinned data."
          @click="copyLocal"
        >
          Copy local draft
        </button>
      </div>
      <Dialog
        :open="!!comparing"
        @update:open="open => { if (!open) comparing = undefined }"
      >
        <DialogContent class="max-h-[80vh] overflow-auto">
          <DialogHeader>
            <DialogTitle>Local changes vs saved v{{ comparing?.draftVersion }}</DialogTitle>
            <DialogDescription>Values are hidden. Keep editing retains your local draft without overwriting the saved version.</DialogDescription>
          </DialogHeader>
          <ul class="space-y-1 text-sm [overflow-wrap:anywhere]">
            <li
              v-for="change in changes"
              :key="change"
            >
              {{ change }}
            </li>
            <li v-if="!changes.length">
              No differences.
            </li>
          </ul>
          <DialogFooter>
            <Button @click="comparing = undefined">
              Keep editing
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      <Alert
        v-if="archivedAt && !stash"
        class="mx-3 my-2 w-auto md:mx-5"
      >
        <Archive />
        <AlertDescription>
          This flow is archived. Restore it from the
          <RouterLink
            :to="{ name: 'flow-archive' }"
            class="underline"
          >flow archive</RouterLink>
          to edit it or start a new run.
        </AlertDescription>
      </Alert>
      <Alert
        v-if="stash"
        class="mx-3 my-2 w-auto md:mx-5"
      >
        <Info />
        <AlertDescription class="flex flex-row flex-wrap items-center gap-x-2 gap-y-1">
          Viewing a past execution (read-only).
          <Button
            variant="link"
            size="sm"
            class="h-auto p-0"
            @click="backToEditor"
          >
            Back to editor
          </Button>
          <Button
            v-if="canSelectExecution && runStatus?.finishedAt"
            variant="link"
            size="sm"
            class="h-auto p-0"
            :disabled="runStatus.dataDiscarded"
            :title="runStatus.dataDiscarded ? 'This execution discarded its data' : undefined"
            @click="copyToCanvas(runStatus.id)"
          >
            Copy to canvas
          </Button>
        </AlertDescription>
      </Alert>
      <DebugSessionBar
        v-if="!stash && debugSession"
        :session="debugSession"
        :changes="sessionChanges"
        :replays="replaysExecution"
        @view="openRun(debugSession.record.id, 'inspect', selectedId)"
        @exit="exitSession"
      />
      <div
        v-if="!readonly && auth.operator && markedNodeIds.length"
        class="mx-3 my-2 flex flex-wrap items-center gap-2 text-xs text-muted-foreground md:mx-5"
      >
        <Switch
          id="honor-node-breakpoints"
          v-model="honorBreakpoints"
        />
        <label for="honor-node-breakpoints">Also use breakpoints when testing one node</label>
        <span>Execute honors breakpoints. Runs with breakpoints execute sequentially.</span>
      </div>
      <Alert
        v-if="paused"
        class="mx-3 my-2 w-auto md:mx-5"
      >
        <Bug />
        <AlertDescription
          class="flex flex-row flex-wrap items-center gap-x-3 gap-y-1"
          role="status"
        >
          <strong>Paused before {{ pausedNodeName }}</strong>
          <span>Expires {{ formatTime(paused.expiresAt) }}. Continue uses the run's original snapshot.</span>
          <Button
            v-if="!stash && run.runId"
            variant="link"
            size="sm"
            class="h-auto p-0"
            @click="openRun(run.runId, 'test', paused.nodeId)"
          >
            Inspect snapshot
          </Button>
          <Button
            v-if="auth.operator"
            size="sm"
            :disabled="continuing"
            @click="continueRun"
          >
            <Play /> Continue
          </Button>
          <Button
            v-if="auth.operator"
            variant="outline"
            size="sm"
            @click="stop"
          >
            <Square /> Cancel
          </Button>
        </AlertDescription>
      </Alert>
      <CanvasErrorBanner
        v-if="run.watchError"
        :key="`${run.runId}:${run.watchError}`"
      >
        <Alert class="pr-10 wrap-anywhere">
          <TriangleAlert />
          <AlertDescription>Live updates stopped: {{ run.watchError }}</AlertDescription>
        </Alert>
      </CanvasErrorBanner>
      <span
        class="sr-only"
        role="alert"
      >{{ runFailure ? 'Execution failed.' : '' }}</span>
      <CanvasErrorBanner
        v-if="runFailure"
        :key="run.runId"
      >
        <ExecutionError
          :title="runFailure.title"
          :message="runFailure.message"
          :details="runFailure.details"
          class="pr-10"
        >
          <template
            v-if="runFailure.node"
            #actions
          >
            <Button
              variant="link"
              size="sm"
              class="h-auto p-0"
              @click="showFailedNode(runFailure.node)"
            >
              Show node
            </Button>
          </template>
        </ExecutionError>
      </CanvasErrorBanner>
    </div>

    <NodePalette
      v-if="!readonly"
      ref="palette"
      :types="store.nodeTypes"
      :legacy="store.descriptors.filter(t => t.replacement && !store.typeMap.has(t.replacement))"
      :has-trigger="triggerIds.length > 0"
      @add="addNode"
    />

    <section class="canvas">
      <div
        ref="canvas"
        class="flow"
        :style="{
          '--flow-edge-arrow': `url(#${arrowId}-main)`,
          '--flow-routed-arrow': `url(#${arrowId}-routed)`,
          '--flow-error-arrow': `url(#${arrowId}-error)`,
        }"
        role="region"
        aria-label="Flow canvas"
        tabindex="0"
        @dragover="onDragOver"
        @dragleave="onDragLeave"
        @drop="onDrop"
        @pointermove="trackPointer"
        @pointerleave="lastPointer = undefined"
        @keydown.capture="onCanvasKeyCapture"
        @keydown="onCanvasKey"
        @contextmenu="openCanvasContextMenu"
      >
        <div
          v-if="dropPreview"
          class="drop-preview"
          :style="{ left: `${dropPreview.x}px`, top: `${dropPreview.y}px` }"
          aria-hidden="true"
        />
        <svg
          aria-hidden="true"
          class="pointer-events-none absolute size-0"
        >
          <defs>
            <marker
              v-for="(color, variant) in arrowColors"
              :id="`${arrowId}-${variant}`"
              :key="variant"
              viewBox="0 0 14 12"
              refX="13"
              refY="6"
              markerWidth="14"
              markerHeight="12"
              markerUnits="userSpaceOnUse"
              orient="auto"
            >
              <path
                d="M1 1.5H7.5L13 6 7.5 10.5H1L3.75 6Z"
                :fill="color"
              />
              <path
                d="M7 3.75 9.75 6 7 8.25"
                fill="none"
                stroke="var(--background)"
                stroke-width="1.4"
                stroke-linecap="round"
                stroke-linejoin="round"
              />
            </marker>
          </defs>
        </svg>
        <!-- @vue-generic {Node<NodeData>, Edge<EdgeData>} -->
        <VueFlow
          v-model:nodes="nodes"
          v-model:edges="edges"
          :nodes-draggable="!readonly"
          :nodes-connectable="!readonly"
          elements-selectable
          nodes-focusable
          edges-focusable
          :delete-key-code="null"
          selection-key-code="Shift"
          :multi-selection-key-code="multiSelectKeys"
          :selection-mode="SelectionMode.Full"
          auto-pan-on-node-drag
          :on-before-delete="beforeDelete"
          :is-valid-connection="readonly ? null : (connection) => validConnection(connection)"
          :connection-line-type="ConnectionLineType.SmoothStep"
          :min-zoom="0.2"
          fit-view
          :fit-view-options="initialFitOptions"
          pan-on-drag
          pan-on-scroll
          :pan-on-scroll-mode="PanOnScrollMode.Free"
          :zoom-on-scroll="false"
          zoom-on-pinch
          :zoom-activation-key-code="ZOOM_KEYS"
          prevent-scrolling
          @connect="connect"
          @connect-end="onConnectEnd"
          @viewport-change-start="closeQuickAdd(); canvasMenuPoint = undefined"
          @edge-click="onEdgeClick"
          @node-click="onNodeClick"
          @node-double-click="onNodeDoubleClick"
          @node-context-menu="openNodeContextMenu"
          @nodes-delete="onNodesDeleted"
          @edges-delete="onEdgesDeleted"
          @node-drag-start="dragging = true"
          @node-drag-stop="dragStop"
          @selection-drag-start="dragging = true"
          @selection-drag-stop="dragStop"
          @selection-start="clearConnectionActions"
          @selection-end="canvas?.focus({ preventScroll: true })"
          @pane-click="onPaneClick"
        >
          <template #edge-smoothstep="edge">
            <FlowEdge
              v-bind="edge"
              :show-actions="activeEdge?.id === edge.id"
              :animate-routing="run.active || (debugRunVisible && !stash)"
              :link="isLink(edge, kindOf)"
              :can-convert="activeEdge?.id === edge.id && !!linkedWire(activeEdge)"
              @insert="(position, button) => openEdgeInsertion(edge.id, position, button)"
              @convert="convertToLink(edge.id)"
              @remove="removeConnection(edge.id)"
            />
          </template>
          <template #node-wormation="node">
            <FrameNode
              v-if="ownsBody(node.data.type) || node.data.type === GROUP"
              :node="canvasNodes.get(node.id) ?? node"
              :count="frameCounts.get(node.id) ?? 0"
              :total="countInput(node.id)"
              :readonly="readonly"
              @resize-start="flushNote(); resizing = $event"
              @resize-end="finishResize(node.id, $event)"
              @add="addInside(node.id, $event)"
              @edit="showDetails(node.id)"
              @toggle="toggleFrame(node.id)"
              @unwrap="unwrap(node.id)"
            >
              <span
                v-if="branchNumbers?.has(node.id)"
                class="pointer-events-none mr-1 min-w-6 rounded-full bg-primary px-1 text-center text-sm/6 font-semibold text-primary-foreground"
                role="img"
                :aria-label="`Output priority ${branchNumbers.get(node.id)} of ${branchNumbers.size}`"
              >{{ branchNumbers.get(node.id) }}</span>
              <NodeActions
                :open="nodeMenu?.id === node.id"
                :point="nodeMenu?.id === node.id ? nodeMenu.point : undefined"
                :readonly="readonly"
                :runnable="false"
                :run-busy="runBusy"
                :can-test="false"
                :can-load-input="false"
                :protect-from-delete="false"
                :can-toggle-disabled="node.data.type === CACHE && canToggleNode(node.data)"
                :node-disabled="node.data.disabled"
                :can-loop="node.data.type === LOOP"
                :can-clear-cache="canClearCache(node.id)"
                :conversion="node.data.type === LOOP && !packageName ? 'Extract steps as sub-flow' : undefined"
                @clear-cache="clearCache(node.id)"
                @toggle-disabled="toggleNodeDisabled(node.id)"
                @convert="extractSelection({ kind: 'body', id: node.id })"
                @update:open="setNodeMenuOpen(node.id, $event)"
                @details="showDetails(node.id)"
                @copy="copySelection(node.id)"
                @duplicate="duplicateSelection(node.id)"
                @loop="wrapSelection(node.id)"
                @delete="unwrap(node.id)"
              />
            </FrameNode>
            <FlowNode
              v-else
              v-bind="node"
              :readonly="readonly"
              :multi="multi"
              :resizing-note="!!resizing"
              class="nokey"
              :warning="warningFor(node.id)"
              :peers="linkRole(node.data.type) && linkNames(node.id, linkRole(node.data.type)!).map(peer => peer.name)"
              :breakpoint="!readonly && !isCacheBody(node.id) && breakpoints.has(node.id)"
              :paused="paused?.nodeId === node.id"
              @resize-start="flushNote(); resizing = $event"
              @resize-end="finishResize(node.id, $event)"
              @style-note="editNote(node.id, $event)"
              @edit="openNodeDetails(node.id)"
            >
              <template #actions>
                <span
                  v-if="branchNumbers?.has(node.id)"
                  class="pointer-events-none absolute -top-5 -left-2 z-10 min-w-6 rounded-full bg-primary px-1 text-center text-sm/6 font-semibold text-primary-foreground ring-2 ring-background"
                  role="img"
                  :aria-label="`Output priority ${branchNumbers.get(node.id)} of ${branchNumbers.size}`"
                >{{ branchNumbers.get(node.id) }}</span>
                <NodeActions
                  :open="nodeMenu?.id === node.id"
                  :point="nodeMenu?.id === node.id ? nodeMenu.point : undefined"
                  :readonly="readonly"
                  :runnable="!!node.data && node.data.type !== 'core.note' && !isCacheBody(node.id)"
                  :run-busy="runBusy || !!paused"
                  :can-replace="replaceable(node.data.type) && !isCacheBody(node.id)"
                  :can-extract="canExtractStep(node.id)"
                  :extraction-blocked="extracting || extractionBlocked"
                  :can-test="nodeMenu?.id === node.id && canTest(node.id)"
                  :test-reason="nodeMenu?.id === node.id ? testProblem(node.id)?.reason : undefined"
                  :pin="nodeMenu?.id === node.id ? pinState(node.id) : undefined"
                  :can-run-from="nodeMenu?.id === node.id && canRunFrom(node.id)"
                  :test-package-flow="!!packageName && node.data?.type === 'trigger.subflow'"
                  :can-load-input="!isCacheBody(node.id) && !typeOf(node.id)?.trigger && !!incomingByNode.get(node.id)?.length"
                  :protect-from-delete="protectedTriggerId === node.id"
                  :can-toggle-disabled="canToggleNode(node.data) && !isLookupFrame(loopOwner(node.id) ?? '')"
                  :node-disabled="!!node.data?.disabled"
                  :can-break="auth.operator && !packageName && node.data?.type !== 'core.note' && !isCacheBody(node.id)"
                  :can-loop="!extracting && !runBusy && !packageName && !typeOf(node.id)?.trigger && node.data?.type !== 'core.note' && !isCacheBody(node.id)"
                  :can-cache="cacheStep(typeOf(node.id), node.data.config, node.data.runtimePorts) && !canvasNodes.get(node.id)?.parentId && !runBusy && !packageName && store.typeMap.has(CACHE)"
                  :conversion="node.data.type === executeKind && node.data.config.flowId && !packageName ? 'Inline sub-flow steps' : undefined"
                  :breakpoint="breakpoints.has(node.id)"
                  @cache="wrapInCache(node.id)"
                  @convert="inlineCall(node.id)"
                  @update:open="setNodeMenuOpen(node.id, $event)"
                  @details="openNodeDetails(node.id)"
                  @run="nodeAction(node.id, $event)"
                  @copy="copySelection(node.id)"
                  @duplicate="duplicateSelection(node.id)"
                  @replace="openReplacement(node.id)"
                  @extract="extractSelection({ kind: 'step', id: node.id })"
                  @loop="wrapSelection(node.id)"
                  @toggle-disabled="toggleNodeDisabled(node.id)"
                  @toggle-breakpoint="toggleBreakpoint(node.id)"
                  @toggle-pin="pinFromMenu(node.id)"
                  @run-from="runFrom(node.id)"
                  @delete="deleteNode(node.id, true)"
                />
              </template>
            </FlowNode>
            <DescriptionPreview
              v-if="node.data.description?.display === 'hover' && node.data.description.text.trim()
                && !dragging && !resizing && !connection.inProgress && !nodeMenu && !flowState.paneDragging && !flowState.userSelectionActive"
              :key="`${id}:${node.id}`"
              :text="node.data.description.text"
            />
            <AttachedDescription
              v-if="node.data.description?.display === 'sticky'"
              :placement="attachments.get(node.id)"
              :name="node.data.name || store.resolve(node.data)?.displayName || node.id"
              :text="node.data.description.text"
              @open="openDescription(node.id)"
            />
          </template>
          <Background />
          <Controls
            :fit-view-options="FIT_VIEW_OPTIONS"
            :show-interactive="!readonly"
          >
            <button
              type="button"
              class="vue-flow__controls-button"
              aria-label="Canvas gestures"
              title="Drag to pan · Shift+drag to select whole nodes · Shift+click to toggle a node"
              @click="toast.info('Drag to pan. Shift+drag selects whole nodes. Shift+click adds or removes a node.')"
            >
              <CircleHelp class="fill-none!" />
            </button>
          </Controls>
          <MiniMap
            v-if="minimap"
            pannable
          />
        </VueFlow>
        <ContextMenuRoot
          :open="!!canvasMenuPoint"
          :modal="false"
          @update:open="!$event && (canvasMenuPoint = undefined)"
        >
          <ContextMenuTrigger
            as="span"
            aria-hidden="true"
            class="fixed size-0"
            :style="{ left: `${canvasMenuPoint?.x ?? 0}px`, top: `${canvasMenuPoint?.y ?? 0}px` }"
          />
          <ContextMenuPortal>
            <ContextMenuContent
              :collision-padding="8"
              aria-label="Canvas actions"
              class="z-50 min-w-40 rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md"
              @keydown.backspace.prevent
              @escape-key-down="dismissCanvasMenu"
            >
              <ContextMenuItem
                v-if="nodes.some(n => n.selected)"
                :disabled="runBusy || readonly"
                class="flex cursor-default items-center rounded-sm px-2 py-1.5 outline-none data-disabled:opacity-50 data-highlighted:bg-accent"
                @select="wrapSelection()"
              >
                Wrap in loop
              </ContextMenuItem>
              <ContextMenuItem
                v-if="!packageName && store.typeMap.has(CACHE) && nodes.some(n => n.selected)"
                :disabled="runBusy || readonly"
                class="flex cursor-default items-center rounded-sm px-2 py-1.5 outline-none data-disabled:opacity-50 data-highlighted:bg-accent"
                @select="wrapInCache()"
              >
                Wrap in Cache
              </ContextMenuItem>
              <ContextMenuItem
                v-if="nodes.some(n => n.selected && !n.parentId)"
                class="flex cursor-default items-center rounded-sm px-2 py-1.5 outline-none data-highlighted:bg-accent"
                @select="groupSelection"
              >
                Group nodes
              </ContextMenuItem>
              <ContextMenuItem
                v-if="singleStep"
                :disabled="extracting || extractionBlocked"
                class="flex cursor-default items-center rounded-sm px-2 py-1.5 outline-none data-disabled:opacity-50 data-highlighted:bg-accent"
                @select="extractSelection({ kind: 'step', id: singleStep })"
              >
                Extract as sub-flow…
              </ContextMenuItem>
              <ContextMenuItem
                v-if="!packageName && nodes.some(n => n.selected)"
                :disabled="extracting || extractionBlocked"
                class="flex cursor-default items-center rounded-sm px-2 py-1.5 outline-none data-highlighted:bg-accent"
                @select="extractSelection({ kind: 'batch' })"
              >
                Extract as batch loop…
              </ContextMenuItem>
              <ContextMenuLabel class="px-2 py-1 text-xs text-muted-foreground">
                Align nodes
              </ContextMenuLabel>
              <ContextMenuItem
                v-for="layout in layouts"
                :key="layout.axis"
                :disabled="!canAlign"
                class="flex cursor-default items-center gap-2 rounded-sm px-2 py-1.5 outline-none data-disabled:opacity-50 data-highlighted:bg-accent [&_svg]:size-4"
                @select="alignNodes(layout.axis)"
              >
                <component :is="layout.axis === 'x' ? ArrowRight : ArrowDown" /> {{ layout.label }}
              </ContextMenuItem>
              <ContextMenuItem
                :disabled="!canAddStickyNote"
                class="mt-1 flex cursor-default items-center gap-2 rounded-sm border-t px-2 py-1.5 outline-none data-disabled:opacity-50 data-highlighted:bg-accent"
                @select="addStickyNote"
              >
                <StickyNote class="size-4" /> Add sticky note
              </ContextMenuItem>
            </ContextMenuContent>
          </ContextMenuPortal>
        </ContextMenuRoot>
      </div>
    </section>
    <Dialog
      v-if="reviewStep"
      open
      @update:open="finishReview()"
    >
      <DialogContent class="max-h-[90dvh] overflow-auto">
        <DialogHeader>
          <DialogTitle>Extract as sub-flow</DialogTitle>
          <DialogDescription class="wrap-anywhere">
            Move “{{ reviewStep.step }}” into a new flow. Execute Flow sends all items
            together, waits and passes the results to the next step.
          </DialogDescription>
        </DialogHeader>
        <form
          class="grid min-w-0 gap-4 text-sm"
          @submit.prevent="finishReview(reviewStep.name)"
        >
          <div class="space-y-1">
            <label
              :for="extractionNameId"
              class="font-medium"
            >Sub-flow name</label>
            <Input
              :id="extractionNameId"
              v-model="reviewStep.name"
              autocomplete="off"
              required
            />
            <p class="text-muted-foreground wrap-anywhere">
              Folder: {{ reviewStep.folder }} · Time zone: {{ reviewStep.zone }}
            </p>
          </div>
          <p>
            This publishes the child now and replaces the node in your parent draft.
            Undo restores the node and keeps the published child.
          </p>
          <p
            v-if="reviewStep.pinned"
            class="font-medium"
          >
            Pinned output will be removed. Undo restores it.
          </p>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              @click="finishReview()"
            >
              Cancel
            </Button>
            <Button
              type="submit"
              :disabled="!reviewStep.name.trim() || extractionBlocked"
            >
              Publish child and replace node
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
    <VersionDialog
      v-model:open="showVersions"
      :flow-id="id"
      :draft-version="draftVersion"
      :published-version="publishedVersion"
      :mode="versionMode"
      :can-clean-up="auth.editor && !!id && !packageName && !readonly"
      :can-restore="auth.editor && !dirty && canWrite && !saving"
      @restored="applySavedFlow"
      @published="updateVersionState"
    />

    <NodeIdDialog
      v-if="renamingNode && !readonly"
      :key="renamingNode"
      :node-id="renamingNode"
      :draft="renameDraft"
      :revision="renameRevision"
      :blocked="idProblem"
      @apply="changeNodeId"
      @close="renamingId = undefined"
    />
    <ManagePins
      v-if="managed?.data && pinPorts(managed.id).length"
      :key="managed.id"
      :node-id="managed.id"
      :pins="managed.data.pinData"
      :ports="pinPorts(managed.id)"
      @apply="setPins(managed.id, $event)"
      @close="managedId = undefined"
    />
    <NodeSidePanel
      v-if="detailsOpen && selected?.data"
      :key="JSON.stringify([id, panelId(selected.id), selected.data.type, readonly])"
      ref="nodePanel"
      :panel-key="panelId(selected.id)"
      :id-problem="idProblem"
      :node-id="selected.id"
      :cache-body="isCacheBody(selected.id)"
      :lookup-body="isLookupFrame(selected.parentId ?? '')"
      :warning="warningFor(selected.id)"
      :config-error="configFailure?.id === selected.id && configFailure.config === JSON.stringify(selected.data.config) ? configFailure.message : undefined"
      :node-type="store.resolve(selected.data)"
      :compiling="store.isPluginCompiling(selected.data.type)"
      :latest-version="store.typeMap.get(selected.data.type)?.behaviorVersion"
      :plugin-versions="pluginVersions"
      :config="selected.data.config"
      :max-width="maxNodePanelWidth"
      :settings="selected.data.settings"
      :runtime-ports="selected.data.runtimePorts"
      :readonly="readonly || paused?.nodeId === selected.id"
      :protect-from-delete="protectedTriggerId === selected.id"
      :run-id="run.runId"
      :inputs="inputViews"
      :input-choice="shownInput?.value"
      :outputs="outputViews"
      :looking="dataSources.looking.value"
      :debugging="!!debugSession"
      :missing="canvasView.missing.has(selected.id)"
      :can-run-from="canRunFrom(selected.id)"
      :run-error="runFailure?.node?.id === selected.id || (partialRun?.id === run.runId && partialRun?.nodeId === selected.id && partialRun.action === 'test') ? runFailure?.message : undefined"
      :name="selected.data.name"
      :description="selected.data.description"
      :pinned="!!selected.data.pinData"
      :busy="runBusy"
      :test-problem="testProblem(selected.id)"
      :test-package-flow="!!packageName && selected.data.type === 'trigger.subflow'"
      :input-sources="inputSources"
      :input-count="inputCount"
      :input-triggers="inputTriggers"
      :input-trigger="inputTriggerId"
      :upstream-nodes="upstreamNodes"
      :trigger-fields="triggerFields"
      :workflow-chat-input="sampleSource?.kind === 'trigger.conversation'"
      :sample-blocks-load="needsTrigger && sampleBlocksLoad"
      :run-finished="!!runStatus?.finishedAt"
      :input-run="partialRun?.id === run.runId && partialRun?.nodeId === selected.id && partialRun.action === 'input'"
      :input-error="runFailure?.message"
      :paused="paused?.nodeId === selected.id"
      @upgrade="upgradeBehavior"
      @use-inline-loop="useInlineLoop"
      @update:config="updateConfig"
      @flush-note="flushNote"
      @update:settings="updateNodeSettings"
      @update:name="updateNodePresentation({ name: $event })"
      @update:description="editDescription"
      @run="nodeAction(selected.id, $event)"
      @update:input-trigger="(trigger) => { if (trigger !== inputTriggerId) void clearSample(); inputTrigger = trigger }"
      @update:input-choice="inputChoice = $event"
      @unpin="unpin([selected.id])"
      @run-from="runFrom(selected.id)"
      @delete="deleteNode(selected.id)"
      @change-id="renamingId = selected.id"
      @close="closeDetails"
      @keydown.esc="!$event.defaultPrevented && closeDetails()"
    >
      <template #route-preview>
        <section
          v-if="approvalRoutes.length"
          class="my-3 space-y-1 border-b pb-3 text-sm"
          aria-label="Approval connections"
        >
          <strong>Possible next steps · {{ runStatus?.flowVersion ? `v${runStatus.flowVersion}` : 'Execution snapshot' }}</strong>
          <p v-if="publishedVersion && publishedVersion !== runStatus?.flowVersion">
            New requests use v{{ publishedVersion }}.
          </p>
          <p class="text-xs text-muted-foreground">
            These are direct connections. Check Output for the recorded route.
          </p>
          <div
            v-for="outcome in approvalRoutes"
            :key="outcome.key"
            class="flex flex-wrap gap-2"
          >
            {{ outcome.key }} →
            <span v-if="!outcome.targets.length">No connected step</span>
            <button
              v-for="target in outcome.targets"
              :key="target"
              class="text-primary-text underline"
              @click="openNodeDetails(target)"
            >
              {{ canvasNodes.get(target)?.data?.name || 'Step' }} ({{ target }}) {{ canvasNodes.get(target)?.data?.disabled ? '· disabled' : '' }}
            </button>
          </div>
        </section>
      </template>
      <template #trigger-input="{ insert }">
        <EnvironmentSelect
          v-if="sampleSource && packageName"
          v-model="memberSamples.environment"
          aria-label="Sample environment"
          class="mb-2"
        />
        <TriggerInput
          v-if="sampleSource && needsTrigger"
          v-model:example="sampleExample"
          :flow-id="id"
          :trigger="sampleSource"
          :fields="triggerFields"
          :sample="triggerSample"
          :webhook-path="sampleWebhookPath"
          :busy="sampleBusy"
          :error="sampleError"
          :editing="sampleEditing"
          @insert="insert"
          @prepare="prepareSelectedSample"
          @clear="clearSample"
          @edit="editSample"
        />
      </template>
      <template #parameters>
        <OutputOrderPanel
          v-if="branchOrder"
          :order="branchOrder"
          :readonly="!canReorder"
          :parallel="flowSettings.parallelNodes"
          @reorder="reorderBranches"
        />
        <LinkPanel
          v-if="selectedLink"
          :key="selected.id"
          :name="nodeName(selected.id)"
          :role="selectedLink.role"
          :peers="selectedLink.peers"
          :choices="selectedLink.choices"
          :readonly="readonly"
          :can-create="selectedLink.canCreate"
          :problem="(peer, picked) => peerProblem(selected!.id, selectedLink!.role, peer, picked)"
          @go="goToNode"
          @apply="(picked, create) => applyPeers(selected!.id, selectedLink!.role, picked, create)"
        />
        <TriggerPanel
          v-if="selectedTriggerPanel"
          :key="selected.id"
          :flow-id="id"
          :node-id="selected.id"
          :kind="selectedTriggerPanel"
          :node-type="selected.data.type"
          :saved-snapshot="savedSnapshot"
          :active="enabled"
          :published-version="publishedVersion"
          :config="selected.data.config"
          :build-draft="draft"
          @run="openRun($event, 'test')"
        />
      </template>
      <template #replacement>
        <p
          v-if="store.retiredIntegrations.includes(selected.data.type)"
          class="text-xs text-destructive"
        >
          {{ selected.data.type }} was removed.
          {{ store.guidedReplacements.includes(selected.data.type)
            ? 'Review its Marketplace replacement in an editable draft.'
            : 'Add a supported node in an editable draft and reconnect it manually.' }}
        </p>
        <PluginReplacement
          v-if="!readonly && (store.guidedReplacements.includes(selected.data.type) || store.resolve(selected.data)?.replacement)"
          :flow-id="props.id"
          :node-id="selected.id"
          :draft-version="draftVersion"
          :disabled="!canWrite || dirty || saving || runBusy || fetching || !!paused"
          @saved="replacementSaved"
        />
      </template>
    </NodeSidePanel>

    <CanvasFooter
      v-model:show-debug="showDebug"
      :debug-available="debugAvailable"
      :debug-panel-id="debugPanelId"
      :history-trace="historyTrace"
      :debug-tab="debugTab"
      :editable="!readonly"
      :can-align="canAlign"
      @logs="openHistoryTab('logs')"
      @trace="openHistoryTab('trace')"
      @align="alignNodes"
    >
      <DebugPanel
        :id="debugPanelId"
        :key="`${auth.user?.tenantId}:${historyTrace ? 'history' : 'editor'}:${traceJump?.key ?? 0}`"
        v-model:tab="debugTab"
        :run-id="auth.tenantContextStale ? undefined : run.runId"
        :revision="logRevision"
        :discarded="runStatus?.dataDiscarded"
        :inspectable="inspectableLogs"
        :upgradeable="upgradeableLogs"
        :empty-message="debugEmptyMessage"
        @inspect="inspectOutput"
        @upgrade="previewLogUpgrade"
        @close="closeDebug"
      >
        <template #trace>
          <RunTracePanel
            :run-id="run.runId"
            :active="run.active"
            :on-canvas="traceNodesOnCanvas"
            :focus-node-id="traceJump?.nodeId"
            :can-explain="assistantAvailable"
            @focus="focusTraceNode"
            @inspect="inspectOutput"
            @explain="openAssistant({
              purpose: AssistantPurpose.EXPLAIN,
              nodeId: $event,
              prompt: 'Explain where this execution spent its time, focusing on this trace node.',
            })"
          />
        </template>
      </DebugPanel>
    </CanvasFooter>

    <AssistantPanel
      v-if="assistantAvailable && assistantEntry"
      v-model:open="assistantOpen"
      :context="{ draft, pinPorts: assistantPinPorts, applyDraft: applyAssistantDraft, entry: assistantEntry, readonly, runId: run.runId }"
      @trace="showTraceEvidence"
    />

    <svg
      v-if="pendingPath"
      class="pending-line"
      aria-hidden="true"
    >
      <path :d="pendingPath" />
    </svg>
    <QuickAddPopup
      :types="quickTypes"
      :anchor="quickAdd?.anchor"
      :title="quickAdd?.placement === 'replace' ? `Replace ${nodeName(quickAdd.id)}` : undefined"
      :hint="quickAdd?.placement === 'replace' ? 'The new node starts empty.' : undefined"
      :need="quickAdd && 'need' in quickAdd ? quickAdd.need : undefined"
      :busy="!!quickAdd && 'inspection' in quickAdd && !!quickAdd.inspection"
      @pick="pickQuickAdd"
      @close="closeQuickAdd"
    />

    <ExecutionsDrawer
      v-model:visible="showExecutions"
      :flow-id="id"
      :current-run-id="run.runId"
      :debugged-run-id="debugSession?.record.id"
      :can-debug="canSelectExecution"
      :can-clean-up="auth.administrator && !!id && !packageName && !packageSnapshot"
      @open="openRun"
      @copy="copyToCanvas"
      @deleted="onRunDeleted"
    />

    <PluginUpgradeReview
      v-if="upgradeSelection"
      :initial="upgradeSelection"
      :draft="upgradeDraft"
      :blocked="readonly || !!paused || runBusy || saving || !canWrite"
      :assistant="assistantAvailable"
      :apply="applyAssistantDraft"
      @close="upgradeSelection = undefined"
    />
    <Dialog v-model:open="showSearch">
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Search canvas</DialogTitle>
          <DialogDescription>Jump to a node or run an editor action.</DialogDescription>
        </DialogHeader>
        <Input
          v-model="canvasSearch"
          aria-label="Find a node or action"
          placeholder="Find a node or action"
          @keydown.enter.prevent="canvasResults[0] && (showSearch = false, canvasResults[0].invoke())"
        />
        <div class="grid max-h-80 gap-1 overflow-auto">
          <Button
            v-for="result in canvasResults"
            :key="result.label"
            variant="ghost"
            class="justify-start"
            @click="showSearch = false; result.invoke()"
          >
            {{ result.label }}
          </Button>
          <p
            v-if="!canvasResults.length"
            class="p-2 text-sm text-muted-foreground"
          >
            No matches.
          </p>
        </div>
      </DialogContent>
    </Dialog>

    <FlowSettingsDialog
      v-if="showSettings && loaded"
      ref="settingsDialog"
      v-model:icon="icon"
      v-model:folder-id="folderId"
      :flow-id="id"
      :flow-name="name"
      :settings="flowSettings"
      :folders="folders"
      :loading-folders="loadingFolders"
      :known-tags="knownTags"
      :timezone="timezone"
      :tenant-zone="tenantZone"
      :package-member="!!packageName"
      :readonly="readonly"
      :canvas-changed="dirty"
      :archiving="archivingFlow"
      :open-limits="openLimits"
      :save-draft="saveSettings"
      @close="showSettings = false"
      @keep="keepSettings"
      @archive="archiveFlow"
    />

    <PackageMemberTestDialog
      v-if="showMemberTest"
      :package-name="packageName"
      :flow-id="id"
      :triggers="memberTestTriggers"
      :preferred-trigger="memberTestTrigger"
      @close="showMemberTest = false"
    />
    <PackageMemberTestDialog
      v-if="memberInputLoad"
      :package-name="packageName"
      :flow-id="id"
      :triggers="inputTriggers"
      :preferred-trigger="inputTriggerId"
      :input-load="memberInputLoad"
      @input-loaded="onMemberInputLoaded"
      @close="memberInputLoad = undefined"
    />
    <Dialog v-model:open="showInput">
      <DialogContent class="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>Run input</DialogTitle>
          <DialogDescription>JSON passed to the Start node. An array becomes one item per element.</DialogDescription>
        </DialogHeader>
        <JsonTextarea
          v-model="runInput"
          class="h-64"
          aria-label="Run input JSON"
          :aria-invalid="!!inputError"
        />
        <small
          v-if="inputError"
          class="text-destructive"
        >{{ inputError }}</small>
        <DialogFooter>
          <Button
            variant="ghost"
            @click="showInput = false"
          >
            Close
          </Button>
          <Button
            :disabled="!!inputError || runBusy"
            @click="executeWithEditedInput"
          >
            <Play /> Execute
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  </div>
</template>

<style scoped>
.workspace {
  display: grid;
  grid-template-columns: auto 1fr;
  grid-template-rows: auto auto auto minmax(0, 1fr) auto;
  height: 100%;
  min-height: 0;
}
.workspace.with-panel {
  grid-template-columns: auto 1fr auto;
}
.workspace.readonly {
  grid-template-columns: 1fr;
}
.workspace.readonly.with-panel {
  grid-template-columns: 1fr auto;
}
.canvas {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
}
.flow {
  --flow-edge-color: color-mix(in srgb, var(--muted-foreground) 70%, var(--primary-text));
  --flow-routed-color: var(--success);
  --xy-background-color: var(--background);
  --xy-edge-stroke: var(--flow-edge-color);
  --xy-edge-stroke-width: 2.5px;
  --xy-connectionline-stroke: var(--primary-text);
  --xy-connectionline-stroke-width: var(--xy-edge-stroke-width);
  position: relative;
  flex: 1;
  min-height: 0;
}
.flow :deep(.vue-flow) {
  color-scheme: inherit;
  overscroll-behavior: contain;
}
/* Shift+click must reach nodes inside a previous selection rectangle. */
.flow :deep(.vue-flow__pane.selection .vue-flow__nodesselection-rect) {
  pointer-events: none;
}
.drop-preview {
  position: absolute;
  z-index: 5;
  width: 108px;
  height: 88px;
  border: 2px dashed var(--primary);
  border-radius: 12px;
  background: color-mix(in srgb, var(--primary) 8%, transparent);
  transform: translate(-50%, -50%);
  pointer-events: none;
}
.pending-line {
  position: fixed;
  inset: 0;
  z-index: 40;
  width: 100vw;
  height: 100vh;
  overflow: visible;
  pointer-events: none;
}
.pending-line path {
  fill: none;
  stroke: var(--primary);
  stroke-width: 2.5px;
  stroke-dasharray: 6 5;
  stroke-linecap: round;
}
.flow :deep(.vue-flow__edge) {
  --xy-edge-stroke-selected: var(--xy-edge-stroke);
}
.flow :deep(.vue-flow__edge.error-edge) {
  --xy-edge-stroke: var(--destructive);
  --flow-edge-arrow: var(--flow-error-arrow);
  --flow-routed-color: var(--destructive);
  --flow-routed-arrow: var(--flow-error-arrow);
}
.flow :deep(.vue-flow__edge.error-edge .vue-flow__edge-path) {
  stroke-dasharray: 4 5;
}
.flow :deep(.vue-flow__edge:is(:hover, .selected, :focus-visible) .vue-flow__edge-path) {
  --xy-edge-stroke-width: 3.5px;
}
.flow :deep(.vue-flow__edge-path) {
  marker-end: var(--flow-edge-arrow);
}
.flow :deep(.vue-flow__edge-path),
.flow :deep(.vue-flow__connection-path) {
  stroke-linecap: round;
  stroke-linejoin: round;
}
:deep(.vue-flow__edge-textbg) {
  fill: var(--card);
}
:deep(.vue-flow__edge-text) {
  font-size: 11px;
  fill: var(--muted-foreground);
}
</style>
