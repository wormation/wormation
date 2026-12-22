<script setup lang="ts">
import { create, fromJsonString } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { Activity, Archive, ChevronRight, Copy, Download, Ellipsis, FolderClosed, FolderInput, FolderPlus, ListTree, Pencil, Plus, Search, Shapes, Tags, Trash2, Upload, X } from '@lucide/vue'
import { useMediaQuery } from '@vueuse/core'
import { DropdownMenuContent, DropdownMenuItem, DropdownMenuPortal, DropdownMenuRoot, DropdownMenuTrigger } from 'reka-ui'
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { useRoute, useRouter, type LocationQueryRaw } from 'vue-router'
import { toast } from 'vue-sonner'

import { errorMessage, flowClient, loadFlowIconChoices, versionClient } from '@/api/client'
import IconPicker from '@/components/IconPicker.vue'
import { notifyError } from '@/lib/errorNotifications'
import SegmentedControl from '@/components/SegmentedControl.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import StatusBadge from '@/components/StatusBadge.vue'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Table, TableBody, TableCell, TableEmpty, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import { useConfirm } from '@/composables/useConfirm'
import { confirmTenantReferences } from '@/flow/variableImport'
import SkillImport from '@/components/ai/SkillImport.vue'
import { registerQuickActions } from '@/composables/useQuickActions'
import FlowDragHandle from '@/flow/FlowDragHandle.vue'
import FlowFolderDialog from '@/flow/FlowFolderDialog.vue'
import FlowIcon from '@/flow/FlowIcon.vue'
import { downloadFlow, resetPreviewPolicy } from '@/flow/exportFlow'
import FlowRowMenu, { type RowAction } from '@/flow/FlowRowMenu.vue'
import FlowSubflowRows from '@/flow/FlowSubflowRows.vue'
import FolderPicker from '@/flow/FolderPicker.vue'
import SavedFlowViews from '@/flow/SavedFlowViews.vue'
import TagPicker from '@/flow/TagPicker.vue'
import { folderPath, type SubflowPage } from '@/flow/directory'
import { directoryRequest, flowListQuery, folderSelection, folderTrail, hasFlowCriteria, hasFlowListQuery } from '@/flow/listViewState'
import { formatTime } from '@/flow/runview'
import { useDirectoryDrag, type DirectoryItem } from '@/flow/useDirectoryDrag'
import { FlowActivityFilter, FlowDirectoryFiltersSchema, FlowListStateSchema, FlowSchema, FlowVersionView, SubflowRole, type Flow, type FlowFolder, type FlowListState, type SavedFlowListView } from '@/gen/wormation/v1/flow_pb'
import { downloadJson } from '@/lib/download'
import { useAuthStore } from '@/stores/auth'

type ListDialog =
  | { kind: 'folder'; folder?: FlowFolder }
  | { kind: 'move'; flow: Flow }
  | { kind: 'bulk-move'; ids: string[] }
  | { kind: 'tags'; flow: Flow }
  | { kind: 'icon'; flow: Flow }
  | { kind: 'filter-tags' }

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const confirm = useConfirm()
const creating = ref(false)
const transferBusy = ref(false)
const importFile = ref<HTMLInputElement>()
const flows = ref<Flow[]>([])
const folders = ref<FlowFolder[]>([])
const knownTags = ref<string[]>([])
const loading = ref(true)
const listError = ref('')
const catalogueError = ref('')
const refreshNumber = ref(0)
const catalogueReady = ref(false)
const heading = ref<HTMLElement>()
const directory = ref<HTMLElement>()
const wide = useMediaQuery('(min-width: 48rem)')
const expandedFlows = reactive(new Set<string>())
const pages = ref(new Map<string, SubflowPage>())
let branchRequest = new AbortController()
const dialog = ref<ListDialog>()
const dialogBusy = ref(false)
const dialogError = ref('')
const selectedFolder = ref('')
const bulkDestination = ref<string>()
const selectedIds = reactive(new Set<string>())
const folderName = ref('')
const selectedTags = ref<string[]>([])
const selectedIcon = ref<string>()
const selectUntagged = ref(false)
const movingItem = ref(false)
const prefsReady = ref(false)
const savedViews = ref<SavedFlowListView[]>([])
const preferredView = ref<string>()
const prefsRequest = new AbortController()
let changedOnMount = false
let pendingState: FlowListState | undefined
let remembering = false
const userId = auth.user?.id
const tenantId = auth.user?.tenantId
const sameTenant = computed(() => !auth.switchingTenant && userId === auth.user?.id && tenantId === auth.user?.tenantId)
const visibleTagCount = 2

const viewOptions = [{ value: 'folders', label: 'Folders' }, { value: 'flat', label: 'Flat list' }]
const versionOptions = [{ value: 'draft', label: 'Draft' }, { value: 'published', label: 'Published' }]
const statusOptions = [{ value: 'all', label: 'Any status' }, { value: 'active', label: 'Active' }, { value: 'inactive', label: 'Inactive' }]
const roleOptions = [{ value: 'all', label: 'Any sub-flow role' }, { value: 'caller', label: 'Calls sub-flows' }, { value: 'callable', label: 'Can be called' }]
const activityOptions = [{ value: 'off', label: 'Any execution activity' }, { value: 'all', label: 'Show activity' }, { value: 'never', label: 'Never run' }, { value: 'idle', label: 'No runs in the last…' }]
const daysOptions = [30, 90, 180].map((days) => ({ value: String(days), label: `${days} days` }))
const modeOptions = [{ value: 'all', label: 'All executions' }, { value: 'production', label: 'Production only' }]

function queryText(key: string): string {
  const value = route.query[key]
  return typeof value === 'string' ? value : ''
}

async function setQuery(changes: LocationQueryRaw, replace = false) {
  if (!prefsReady.value) changedOnMount = true
  const query = { ...route.query, ...changes }
  query.view ||= 'folders'
  const failure = await (replace ? router.replace({ query }) : router.push({ query }))
  if (!failure && prefsReady.value && route.name === 'flows' && locationReady.value) void rememberState(listState.value)
}

function setFilter(key: string, value: string | undefined, defaultValue = 'all') {
  return setQuery({ [key]: value && value !== defaultValue ? value : undefined })
}

const view = computed({
  get: () => queryText('view') === 'flat' ? 'flat' : 'folders',
  set: (value) => { void setQuery({ view: value }) },
})
const version = computed({
  get: () => queryText('version') === 'published' ? 'published' : 'draft',
  set: (value) => { void setFilter('version', value, 'draft') },
})
const versionValue = computed(() => version.value === 'published' ? FlowVersionView.PUBLISHED : FlowVersionView.DRAFT)
const searchInput = ref(queryText('q'))
watch(() => queryText('q'), (value) => { searchInput.value = value })
watch(searchInput, (value, _, onCleanup) => {
  if (value === queryText('q')) return
  const timer = setTimeout(() => { void setQuery({ q: value || undefined }, true) }, 200)
  onCleanup(() => clearTimeout(timer))
})
const selection = computed(() => folderSelection(route.query.folder))
const folderId = computed(() => selection.value.id)
const folderValue = computed(() => folderId.value || (selection.value.kind === 'unfiled' ? 'unfiled' : 'all'))
const includeSubfolders = computed(() => queryText('subfolders') !== 'no')
const status = computed(() => queryText('status') || 'all')
const role = computed(() => queryText('role') || 'all')
const activity = computed(() => auth.operator ? queryText('activity') || 'off' : 'off')
const days = computed(() => ['30', '180'].includes(queryText('days')) ? queryText('days') : '90')
const mode = computed(() => queryText('mode') === 'production' ? 'production' : 'all')
const tags = computed(() => {
  const values = route.query.tag
  return (Array.isArray(values) ? values : [values]).filter((value): value is string => typeof value === 'string' && value !== '')
})
const untagged = computed(() => queryText('untagged') === 'yes' && !tags.value.length)

const filters = computed(() => create(FlowDirectoryFiltersSchema, {
  search: queryText('q'),
  folderId: folderId.value,
  includeSubfolders: includeSubfolders.value,
  unfiled: folderValue.value === 'unfiled',
  active: status.value === 'active' ? true : status.value === 'inactive' ? false : undefined,
  tags: tags.value,
  untagged: untagged.value,
  subflowRole: role.value === 'caller' ? SubflowRole.CALLER : role.value === 'callable' ? SubflowRole.CALLABLE : SubflowRole.UNSPECIFIED,
  version: versionValue.value,
  activity: activity.value === 'idle' ? FlowActivityFilter.IDLE : activity.value === 'never' ? FlowActivityFilter.NEVER : FlowActivityFilter.UNSPECIFIED,
  idleDays: Number(days.value),
  productionOnly: mode.value === 'production',
  includeActivity: activity.value !== 'off',
}))
const filtering = computed(() => hasFlowCriteria(filters.value))
const requestFilters = computed(() => directoryRequest(filters.value, view.value === 'flat'))
const listState = computed(() => create(FlowListStateSchema, { flat: view.value === 'flat', filters: filters.value }))
const viewSignature = computed(() => JSON.stringify(flowListQuery(listState.value, auth.operator)))
const activeSavedView = computed(() => {
  const matches = savedViews.value.filter((saved) =>
    saved.state && JSON.stringify(flowListQuery(saved.state, auth.operator)) === viewSignature.value,
  )
  return matches.find((saved) => saved.id === preferredView.value) ?? matches[0]
})

async function rememberState(state: FlowListState) {
  pendingState = state
  if (remembering) return
  remembering = true
  try {
    while (pendingState && sameTenant.value) {
      const current = pendingState
      pendingState = undefined
      try {
        await flowClient.rememberFlowListView({ state: current }, { timeoutMs: 3000 })
      } catch (error) {
        if (route.name === 'flows') notifyError('Could not remember the flow filters', { error })
      }
    }
  } finally {
    pendingState = undefined
    remembering = false
  }
}

onMounted(async () => {
  const initialQuery = hasFlowListQuery(route.query)
  try {
    const { views, last } = await flowClient.getFlowListViews({}, { timeoutMs: 3000, signal: prefsRequest.signal })
    if (prefsRequest.signal.aborted || route.name !== 'flows') return
    savedViews.value = views
    if (last && !initialQuery && !changedOnMount && !hasFlowListQuery(route.query)) {
      const query = flowListQuery(last, auth.operator)
      if (Object.values(query).some((value) => value !== undefined)) await router.replace({ query: { ...route.query, ...query } })
    }
  } catch (error) {
    if (!prefsRequest.signal.aborted && route.name === 'flows') {
      notifyError('Could not load saved views', { error })
    }
  } finally {
    prefsReady.value = true
    if (changedOnMount && !prefsRequest.signal.aborted && route.name === 'flows' && locationReady.value) void rememberState(listState.value)
  }
})

function applySavedView(saved: SavedFlowListView) {
  if (!saved.state) return
  preferredView.value = saved.id
  void setQuery(flowListQuery(saved.state, auth.operator))
}

function storeSavedView(saved: SavedFlowListView) {
  preferredView.value = saved.id
  savedViews.value = [...savedViews.value.filter((view) => view.id !== saved.id), saved]
    .sort((a, b) => a.name.localeCompare(b.name))
}

const folderOptions = computed(() => [
  { value: 'unfiled', label: 'Unfiled' },
  ...folders.value.map((folder) => ({ value: folder.id, label: folderPath(folder.path) }))
    .sort((a, b) => a.label.localeCompare(b.label)),
])
const folderFilters = computed(() => [{ value: 'all', label: 'All folders' }, ...folderOptions.value])
const chips = computed<{ label: string; clear: LocationQueryRaw }[]>(() => {
  const result = tags.value.map((tag) => ({ label: tag, clear: { tag: tags.value.filter((item) => item !== tag) } }))
  const choices: { label?: string; clear: LocationQueryRaw }[] = [
    { label: filters.value.search.trim() ? `Search: ${filters.value.search.trim()}` : undefined, clear: { q: undefined } },
    { label: view.value === 'flat' && folderValue.value !== 'all' ? folderFilters.value.find(({ value }) => value === folderValue.value)?.label ?? 'Selected folder' : undefined, clear: { folder: undefined, subfolders: undefined } },
    { label: status.value !== 'all' ? statusOptions.find(({ value }) => value === status.value)?.label : undefined, clear: { status: undefined } },
    { label: role.value !== 'all' ? roleOptions.find(({ value }) => value === role.value)?.label : undefined, clear: { role: undefined } },
    { label: untagged.value ? 'Untagged' : undefined, clear: { untagged: undefined } },
    { label: activity.value === 'never' ? 'Never run' : activity.value === 'idle' ? `No runs in ${days.value} days` : undefined, clear: { activity: undefined, mode: undefined, days: undefined } },
    { label: activity.value !== 'off' && mode.value === 'production' ? 'Production only' : undefined, clear: { mode: undefined } },
  ]
  return [...result, ...choices.flatMap(({ label, clear }) => label ? [{ label, clear }] : [])]
})
const foldersById = computed(() => new Map(folders.value.map((folder) => [folder.id, folder])))
const trail = computed(() => folderTrail(folderId.value, foldersById.value))
const unavailable = computed(() => catalogueReady.value && (selection.value.kind === 'invalid' || !trail.value))
const locationReady = computed(() => sameTenant.value && catalogueReady.value && prefsReady.value && !unavailable.value)
const currentFolder = computed(() => trail.value?.at(-1))
const locationName = computed(() => currentFolder.value?.name ?? (filters.value.unfiled ? 'Unfiled' : 'Flows'))
const ancestors = computed(() => {
  if (selection.value.kind === 'root') return []
  return [{ id: '', name: 'Flows' }, ...(trail.value?.slice(0, -1) ?? [])]
})
const overflow = computed(() => ancestors.value.length > (wide.value ? 4 : 1) ? ancestors.value.slice(0, -1) : [])
const visibleParents = computed(() => ancestors.value.slice(overflow.value.length))

function folderQuery(id: string) {
  return { view: 'folders', folder: id || undefined, subfolders: id ? route.query.subfolders : undefined }
}

function folderHref(id: string) {
  return router.resolve({ name: 'flows', query: { ...route.query, ...folderQuery(id) } }).href
}

function followFolder(event: MouseEvent, id: string) {
  if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
  event.preventDefault()
  void setQuery(folderQuery(id))
}

watch(folderValue, (_, previous) => {
  if (!locationReady.value || view.value !== 'folders') return
  const child = directory.value?.querySelector<HTMLElement>(`[data-folder-id="${previous}"]`)
  const target = child ?? heading.value
  target?.focus()
}, { flush: 'post' })

function isWithinFolder(id: string, ancestor: string) {
  const parents = folderTrail(id, foldersById.value)
  return !parents || parents.some((folder) => folder.id === ancestor)
}

const { hoveredFolder, startDrag, endDrag, hoverFolder, leaveFolder, dropOnFolder } = useDirectoryDrag({
  enabled: () => locationReady.value && auth.editor && view.value === 'folders' && !movingItem.value && !loading.value,
  canDrop,
  isExpanded: () => false,
  expand: () => {},
  move: moveDroppedItem,
})

const dialogFolders = computed(() => {
  if (dialog.value?.kind !== 'folder' || !dialog.value.folder) return folders.value
  const excluded = dialog.value.folder.id
  return folders.value.filter((folder) => !isWithinFolder(folder.id, excluded))
})
const children = computed(() => view.value === 'flat' || filters.value.unfiled || !locationReady.value ? []
  : folders.value.filter((folder) => folder.parentId === folderId.value).sort((a, b) => a.name.localeCompare(b.name)))
const visibleIds = computed(() => new Set(flows.value.map((flow) => flow.id)))
const allVisibleSelected = computed(() => visibleIds.value.size > 0 && selectedIds.size === visibleIds.value.size)
const selectionLocked = computed(() => loading.value || !!listError.value || movingItem.value || dialogBusy.value || !!auth.switchingTenant)
const columnCount = computed(() => auth.editor ? 7 : 6)
const canMoveSelection = computed(() => {
  const current = dialog.value
  return current?.kind === 'bulk-move' && auth.editor && !selectionLocked.value
    && current.ids.every((id) => selectedIds.has(id))
    && folderOptions.value.some(({ value }) => value === bulkDestination.value)
})

watch(visibleIds, (ids) => {
  if (loading.value || listError.value) return
  for (const id of selectedIds) {
    if (!ids.has(id)) selectedIds.delete(id)
  }
})
watch([sameTenant, () => auth.editor], () => {
  selectedIds.clear()
  dialog.value = undefined
  invalidateBranches()
})

function toggleVisibleSelection() {
  if (allVisibleSelected.value) {
    selectedIds.clear()
    return
  }
  for (const id of visibleIds.value) selectedIds.add(id)
}

function openBulkMove() {
  if (selectionLocked.value || !selectedIds.size) return
  bulkDestination.value = undefined
  openDialog({ kind: 'bulk-move', ids: [...selectedIds] })
}

function invalidateBranches() {
  branchRequest.abort()
  branchRequest = new AbortController()
  pages.value = new Map()
}

const filterKey = computed(() => JSON.stringify([view.value, route.query.folder, filters.value]))
watch(filterKey, () => {
  selectedIds.clear()
  expandedFlows.clear()
  invalidateBranches()
})
watch([filterKey, locationReady], async (_, __, onCleanup) => {
  flows.value = []
  listError.value = ''
  loading.value = true
  if (!locationReady.value) return
  const request = new AbortController()
  onCleanup(() => request.abort())
  try {
    const result = await flowClient.listFlows({ filters: requestFilters.value }, { signal: request.signal })
    if (!request.signal.aborted) flows.value = result.flows.sort((a, b) => a.name.localeCompare(b.name))
  } catch (error) {
    if (!request.signal.aborted) listError.value = errorMessage(error)
  } finally {
    if (!request.signal.aborted) loading.value = false
  }
}, { immediate: true })

watch([refreshNumber, sameTenant], async (_, __, onCleanup) => {
  catalogueReady.value = false
  if (!sameTenant.value) {
    folders.value = []
    knownTags.value = []
    return
  }
  const request = new AbortController()
  onCleanup(() => request.abort())
  catalogueError.value = ''
  try {
    const result = await flowClient.listFlowFolders({}, { signal: request.signal })
    if (!request.signal.aborted) {
      folders.value = result.folders
      knownTags.value = result.tags
      catalogueReady.value = true
    }
  } catch (error) {
    if (!request.signal.aborted) catalogueError.value = errorMessage(error)
  }
}, { immediate: true })
onBeforeUnmount(() => {
  prefsRequest.abort()
  branchRequest.abort()
})

function refresh() {
  invalidateBranches()
  refreshNumber.value++
}

async function loadBranch(id: string, offset?: number) {
  const page = pages.value.get(id)
  if (page?.loading || (offset === undefined && page && !page.error)) return
  const signal = branchRequest.signal
  const rows = page?.rows ?? []
  pages.value.set(id, { rows, nextOffset: offset, loading: true })
  try {
    const result = await flowClient.listFlowSubflows({ id, version: versionValue.value, offset }, { signal })
    if (!signal.aborted) pages.value.set(id, {
      rows: [...rows, ...result.subflows], nextOffset: result.nextOffset, loading: false,
    })
  } catch (error) {
    if (!signal.aborted) pages.value.set(id, { rows, nextOffset: offset, loading: false, error: errorMessage(error) })
  }
}

function toggle(set: Set<string>, value: string) {
  if (!set.delete(value)) set.add(value)
}

function canDrop(item: DirectoryItem, destination: string) {
  return (!destination || foldersById.value.has(destination)) && item.parentId !== destination
    && (item.kind === 'flow' || !isWithinFolder(destination, item.id))
}

function moved(name: string, destination: string, kind: DirectoryItem['kind'] = 'flow') {
  const label = foldersById.value.get(destination)?.name ?? (kind === 'flow' ? 'Unfiled' : 'Top level')
  toast.success(`Moved ${name} to ${label}`, {
    action: {
      label: 'Open destination',
      onClick: () => {
        if (sameTenant.value) void router.push({ name: 'flows', query: { view: 'folders', folder: destination || undefined } })
      },
    },
  })
}

async function moveItem(item: Pick<DirectoryItem, 'kind' | 'id'>, destination: string) {
  if (item.kind === 'flow') {
    await flowClient.moveFlow({ id: item.id, folderId: destination })
  } else {
    await flowClient.saveFlowFolder({ id: item.id, parentId: destination, keepName: true })
  }
}

async function moveDroppedItem(item: DirectoryItem, folderId: string) {
  movingItem.value = true
  try {
    await moveItem(item, folderId)
    moved(item.name, folderId, item.kind)
    refresh()
  } catch (error) {
    notifyError(`Could not move ${item.name}`, { error })
  } finally {
    movingItem.value = false
  }
}

function clearFilters() {
  searchInput.value = ''
  return setQuery({ q: undefined, ...(view.value === 'flat' ? { folder: undefined, subfolders: undefined } : {}), status: undefined, role: undefined,
    tag: undefined, untagged: undefined, activity: undefined, days: undefined, mode: undefined })
}

function filterTag(tag: string) {
  if (!tags.value.includes(tag)) void setQuery({ tag: [...tags.value, tag], untagged: undefined })
}

function openDialog(next: ListDialog, folder = '') {
  dialogError.value = ''
  selectedFolder.value = folder
  folderName.value = next.kind === 'folder' ? next.folder?.name ?? '' : ''
  selectedTags.value = next.kind === 'tags' ? [...next.flow.settings?.tags ?? []] : [...tags.value]
  selectedIcon.value = next.kind === 'icon' ? next.flow.icon : undefined
  selectUntagged.value = untagged.value
  dialog.value = next
}

const dialogTitle = computed(() => {
  switch (dialog.value?.kind) {
    case 'move': return 'Move to folder'
    case 'bulk-move': return 'Move selected flows'
    case 'tags': return 'Edit tags'
    case 'icon': return 'Edit icon'
    case 'filter-tags': return 'Filter by tags'
    default: return ''
  }
})

async function saveDialog() {
  const current = dialog.value
  if (!current || dialogBusy.value) return
  if (current.kind === 'bulk-move' && !canMoveSelection.value) return
  dialogError.value = ''
  dialogBusy.value = true
  try {
    switch (current.kind) {
      case 'folder':
        await flowClient.saveFlowFolder({ id: current.folder?.id, parentId: selectedFolder.value, name: folderName.value.trim() })
        if (current.folder && current.folder.parentId !== selectedFolder.value) moved(folderName.value.trim(), selectedFolder.value, 'folder')
        break
      case 'move':
        await moveItem({ kind: 'flow', id: current.flow.id }, selectedFolder.value)
        moved(current.flow.name, selectedFolder.value)
        break
      case 'bulk-move': {
        const target = folderOptions.value.find(({ value }) => value === bulkDestination.value)
        if (!target) return
        const destination = target.value === 'unfiled' ? '' : target.value
        await flowClient.moveFlows({ ids: current.ids, folderId: destination })
        selectedIds.clear()
        const count = current.ids.length
        moved(`${count} ${count === 1 ? 'flow' : 'flows'}`, destination)
        break
      }
      case 'tags':
        await flowClient.updateFlowTags({ id: current.flow.id, tags: selectedTags.value, expectedDraftVersion: current.flow.draftVersion })
        break
      case 'icon': {
        const icon = selectedIcon.value
        if (icon === current.flow.icon) break
        await flowClient.updateFlowIcon({
          id: current.flow.id,
          change: icon === undefined ? { case: 'clearIcon', value: true } : { case: 'setIcon', value: icon },
        })
        if (dialog.value !== current) return
        flows.value = flows.value.map((flow) => flow.id === current.flow.id ? { ...flow, icon } : flow)
        break
      }
      case 'filter-tags':
        await setQuery({ tag: selectUntagged.value ? undefined : selectedTags.value, untagged: selectUntagged.value ? 'yes' : undefined })
        dialog.value = undefined
        return
    }
    dialog.value = undefined
    refresh()
  } catch (error) {
    if (current.kind === 'icon' && dialog.value !== current) return
    if (current.kind === 'tags' && ConnectError.from(error).code === Code.FailedPrecondition) {
      notifyError('Could not update the tags', { error, message: 'The flow draft changed. Reopen Edit tags to apply your changes.' })
      dialog.value = undefined
      refresh()
    } else if (current.kind === 'bulk-move' && ConnectError.from(error).code === Code.NotFound) {
      dialogError.value = 'A selected flow or the destination is no longer available. Review your selection or choose another folder.'
      refresh()
    } else {
      dialogError.value = errorMessage(error)
    }
  } finally {
    dialogBusy.value = false
  }
}

async function createFlow(destination = folderId.value) {
  if (!locationReady.value || !auth.editor) return
  creating.value = true
  try {
    const { flow } = await flowClient.createFlow({ name: 'Untitled flow', folderId: destination })
    if (flow) await router.push(`/flows/${flow.id}`)
  } catch (error) {
    notifyError('Could not create the flow', { error })
  } finally {
    creating.value = false
  }
}

async function archive(flow: Flow) {
  const ok = await confirm({
    title: 'Archive flow',
    message: `Archive “${flow.name}”? New runs will be blocked. Its versions and execution history will remain available.`,
    confirmLabel: 'Archive',
  })
  if (!ok) return
  try {
    await flowClient.archiveFlow({ id: flow.id })
    toast.success('Flow archived')
    refresh()
  } catch (error) {
    notifyError('Could not archive the flow', { error })
  }
}

async function removeFolder(folder: FlowFolder) {
  const ok = await confirm({
    title: 'Delete folder',
    message: `Delete the empty folder “${folder.name}”?`,
    confirmLabel: 'Delete',
    destructive: true,
  })
  if (!ok) return
  try {
    await flowClient.deleteFlowFolder({ id: folder.id })
    if (folderId.value === folder.id) await setQuery(folderQuery(folder.parentId), true)
    refresh()
  } catch (error) {
    notifyError('Could not delete the folder', { error })
  }
}

async function loadDefinition(id: string) {
  const { flow } = await flowClient.getFlow({ id })
  if (!flow) throw new Error('Flow not found')
  return flow
}

async function saveCopy(flow: Flow, name: string, destination?: string, importDraft = false) {
  const { flow: saved } = await flowClient.saveFlow({
    importDraft,
    flow: { name, enabled: false, settings: flow.settings, nodes: flow.nodes, edges: flow.edges },
    folderId: destination,
  })
  if (saved) await router.push(`/flows/${saved.id}`)
}

async function duplicate(flow: Flow) {
  transferBusy.value = true
  try {
    const source = await loadDefinition(flow.id)
    await saveCopy(source, `${source.name} copy`, source.folderId)
  } catch (error) {
    notifyError('Could not duplicate the flow', { error })
  } finally {
    transferBusy.value = false
  }
}

async function exportFlow(id: string) {
  transferBusy.value = true
  try {
    await downloadFlow(await loadDefinition(id))
  } catch (error) {
    notifyError('Could not export the flow', { error })
  } finally {
    transferBusy.value = false
  }
}

async function exportSelectedFlows() {
  if (!selectedIds.size || selectionLocked.value || transferBusy.value) return
  transferBusy.value = true
  try {
    const { bundleJson } = await versionClient.exportBundle({ flowIds: [...selectedIds] })
    downloadJson(bundleJson, 'wormation-flows.bundle.json')
  } catch (error) {
    notifyError('Could not export the selected flows', { error })
  } finally {
    transferBusy.value = false
  }
}

const skillImport = ref<InstanceType<typeof SkillImport>>()
async function importFlow() {
  const input = importFile.value
  const file = input?.files?.[0]
  if (!input || !file) return
  input.value = ''
  transferBusy.value = true
  try {
    if (file.size > 4 * 1024 * 1024) {
      notifyError('Could not import the flow', { message: 'Flow import is limited to 4 MiB.' })
      return
    }
    const text = await file.text()
    const document: unknown = JSON.parse(text)
    if (!await confirmTenantReferences(document)) return
    if (document && typeof document === 'object' && ('flows' in document || 'batches' in document)) {
      const variables = 'variables' in document ? document.variables : undefined
      if (variables && typeof variables === 'object' && Object.keys(variables).length > 0) {
        notifyError('Could not import the flow bundle', {
          message: 'Use Environments → Flow bundles to choose where to import this bundle’s variables.',
        })
        return
      }
      const skillChoices = await skillImport.value?.review(document)
      if (!skillChoices) return
      const { flowIds } = await versionClient.importBundle({ bundleJson: text, skillChoices })
      const [id] = flowIds
      if (flowIds.length === 1 && id) {
        await router.push(`/flows/${id}`)
      } else {
        refresh()
        toast.success(`Imported ${flowIds.length} inactive drafts`)
      }
      return
    }
    const flow = resetPreviewPolicy(fromJsonString(FlowSchema, text))
    if (flow.settings) flow.settings.errorFlowId = ''
    const destination = folderValue.value === 'unfiled' ? '' : folderId.value || undefined
    await saveCopy(flow, flow.name || 'Imported flow', destination, true)
  } catch (error) {
    notifyError('Could not import the flow', {
      error, message: error instanceof ConnectError ? undefined : 'Choose a valid Wormation flow or flow bundle JSON file.',
    })
  } finally {
    transferBusy.value = false
  }
}

function activityLabel(flow: Flow) {
  const data = flow.activity
  if (!data) return '—'
  if (!data.lastStartedAt) return data.historyComplete ? 'Never run' : 'History incomplete'
  const observed = !data.historyComplete && Date.parse(data.lastStartedAt) < Date.parse(data.observedSince)
  return `${observed ? 'Last observed: ' : ''}${formatTime(data.lastStartedAt)}`
}

function folderActions(folder: FlowFolder): RowAction[] {
  return [
    { label: 'New flow', icon: Plus, run: () => createFlow(folder.id), disabled: creating.value },
    { label: 'New subfolder', icon: FolderPlus, run: () => openDialog({ kind: 'folder' }, folder.id) },
    { label: 'Edit folder', icon: Pencil, run: () => openDialog({ kind: 'folder', folder }, folder.parentId) },
    {
      label: 'Delete folder', icon: Trash2, run: () => removeFolder(folder), destructive: true,
      disabled: folder.hasContents,
      description: folder.hasContents ? 'Move flows and subfolders out first. Archived flows also count.' : undefined,
    },
  ]
}

function flowActions(flow: Flow): RowAction[] {
  const exportJson = { label: 'Export JSON', icon: Download, run: () => exportFlow(flow.id), disabled: transferBusy.value }
  if (!auth.editor) return [exportJson]
  return [
    { label: 'Move to folder', icon: FolderInput, run: () => openDialog({ kind: 'move', flow }, flow.folderId) },
    { label: 'Edit tags', icon: Tags, run: () => openDialog({ kind: 'tags', flow }) },
    { label: 'Edit icon', icon: Shapes, run: () => openDialog({ kind: 'icon', flow }) },
    { label: 'Duplicate', icon: Copy, run: () => duplicate(flow), disabled: transferBusy.value },
    exportJson,
    { label: 'Archive flow', icon: Archive, run: () => archive(flow) },
  ]
}
registerQuickActions('Flow list actions', [
  { id: 'new-flow', label: 'New flow', available: () => locationReady.value && auth.editor && !creating.value, run: () => createFlow() },
  { id: 'new-folder', label: 'New folder', available: () => locationReady.value && auth.editor && !filters.value.unfiled, run: () => openDialog({ kind: 'folder' }, folderId.value) },
  { id: 'move-flows', label: 'Move selected flows', available: () => auth.editor && selectedIds.size > 0 && !selectionLocked.value, run: openBulkMove },
  { id: 'clear-filters', label: 'Clear filters', available: () => chips.value.length > 0, run: clearFilters },
])
</script>

<template>
  <section
    ref="directory"
    class="p-5"
  >
    <SkillImport ref="skillImport" />
    <header class="mb-4 flex flex-wrap items-center justify-between gap-3">
      <h1
        ref="heading"
        tabindex="-1"
        class="rounded-sm text-2xl font-semibold focus-visible:ring-2 focus-visible:ring-ring"
      >
        Flows
      </h1>
      <div class="flex flex-wrap items-center gap-2">
        <Button
          variant="outline"
          as-child
        >
          <RouterLink :to="{ name: 'flow-archive' }">
            <Archive /> Archive
          </RouterLink>
        </Button>
        <Button
          v-if="auth.operator"
          variant="outline"
          as-child
        >
          <RouterLink :to="{ name: 'flow-health' }">
            <Activity /> Flow health
          </RouterLink>
        </Button>
        <SegmentedControl
          v-model="view"
          :options="viewOptions"
          aria-label="Flow list view"
        />
        <template v-if="auth.editor">
          <input
            ref="importFile"
            type="file"
            accept=".json,application/json"
            hidden
            @change="importFlow"
          >
          <Button
            variant="outline"
            :disabled="transferBusy || !locationReady"
            @click="importFile?.click()"
          >
            <Upload /> Import JSON
          </Button>
          <Button
            v-if="!filters.unfiled"
            variant="outline"
            :disabled="!locationReady"
            @click="openDialog({ kind: 'folder' }, folderId)"
          >
            <FolderPlus /> New folder
          </Button>
          <Button
            :disabled="creating || !locationReady"
            @click="createFlow()"
          >
            <Plus /> New flow
          </Button>
        </template>
      </div>
    </header>

    <div class="mb-3 space-y-3 rounded-lg border bg-muted/25 p-3">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="relative w-full sm:max-w-sm">
          <Search
            aria-hidden="true"
            class="pointer-events-none absolute start-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground"
          />
          <Input
            v-model="searchInput"
            type="search"
            class="ps-8"
            placeholder="Search flows, tags, and folders"
            aria-label="Search flows, tags, and folders"
            :maxlength="300"
          />
        </div>
        <div class="flex items-center gap-2 whitespace-nowrap text-sm text-muted-foreground">
          Sub-flow links
          <SegmentedControl
            v-model="version"
            :options="versionOptions"
            aria-label="Version of sub-flow links"
          />
        </div>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <div
          v-if="view === 'flat'"
          class="w-44"
        >
          <SimpleSelect
            :model-value="folderValue"
            :options="folderFilters"
            aria-label="Filter by folder"
            @update:model-value="(value) => setFilter('folder', value)"
          />
        </div>
        <label
          v-if="folderId && (view === 'flat' || filtering)"
          class="inline-flex items-center gap-1.5 px-1 text-xs"
        >
          <input
            type="checkbox"
            :checked="includeSubfolders"
            @change="setFilter('subfolders', includeSubfolders ? 'no' : 'all')"
          >
          Include subfolders
        </label>
        <div class="w-34">
          <SimpleSelect
            :model-value="status"
            :options="statusOptions"
            aria-label="Filter by active status"
            @update:model-value="(value) => setFilter('status', value)"
          />
        </div>
        <div class="w-44">
          <SimpleSelect
            :model-value="role"
            :options="roleOptions"
            aria-label="Filter by sub-flow role"
            @update:model-value="(value) => setFilter('role', value)"
          />
        </div>
        <Button
          variant="outline"
          size="sm"
          @click="openDialog({ kind: 'filter-tags' })"
        >
          <Tags /> Tags{{ tags.length ? ` (${tags.length})` : '' }}
        </Button>
        <template v-if="auth.operator">
          <div class="w-52">
            <SimpleSelect
              :model-value="activity"
              :options="activityOptions"
              aria-label="Filter by execution activity"
              @update:model-value="(value) => setFilter('activity', value, 'off')"
            />
          </div>
          <div
            v-if="activity === 'idle'"
            class="w-27"
          >
            <SimpleSelect
              :model-value="days"
              :options="daysOptions"
              aria-label="Idle period"
              @update:model-value="(value) => setFilter('days', value, '90')"
            />
          </div>
          <div
            v-if="activity !== 'off'"
            class="w-39"
          >
            <SimpleSelect
              :model-value="mode"
              :options="modeOptions"
              aria-label="Execution activity scope"
              @update:model-value="(value) => setFilter('mode', value)"
            />
          </div>
        </template>
        <SavedFlowViews
          v-if="locationReady"
          :views="savedViews"
          :state="listState"
          :selected="activeSavedView"
          @apply="applySavedView"
          @saved="storeSavedView"
          @reloaded="(views) => savedViews = views"
          @deleted="(id) => savedViews = savedViews.filter((saved) => saved.id !== id)"
        />
      </div>
      <div
        v-if="chips.length"
        class="flex flex-wrap items-center gap-1.5"
      >
        <Button
          v-for="chip in chips"
          :key="`${Object.keys(chip.clear)[0]}:${chip.label}`"
          size="sm"
          variant="secondary"
          :aria-label="`Remove filter: ${chip.label}`"
          @click="setQuery(chip.clear)"
        >
          {{ chip.label }} <X />
        </Button>
        <Button
          size="sm"
          variant="ghost"
          @click="clearFilters"
        >
          Clear filters
        </Button>
      </div>
    </div>

    <div
      v-if="listError || catalogueError"
      class="mb-3 flex items-center gap-2 text-sm text-destructive"
      role="alert"
    >
      {{ listError || catalogueError }}
      <Button
        size="sm"
        variant="outline"
        @click="refresh"
      >
        Retry
      </Button>
    </div>
    <div
      v-if="unavailable"
      class="flex items-center gap-3 rounded-md border p-4 text-sm"
      role="alert"
    >
      Folder unavailable
      <Button
        size="sm"
        variant="outline"
        @click="setQuery(folderQuery(''), true)"
      >
        Go to Flows
      </Button>
    </div>
    <div class="sticky top-0 z-10 mb-1 flex min-h-10 flex-wrap items-center gap-x-4 gap-y-1 border-b bg-background pb-1 text-sm">
      <nav
        v-if="view === 'folders' && locationReady"
        aria-label="Flow folders"
        class="flex min-w-0 max-w-full items-center gap-1"
      >
        <DropdownMenuRoot
          v-if="overflow.length"
          :modal="false"
        >
          <DropdownMenuTrigger as-child>
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label="Show parent folders"
            >
              <Ellipsis />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent
              align="start"
              :side-offset="4"
              class="z-50 max-h-(--reka-dropdown-menu-content-available-height) min-w-40 max-w-72 overflow-y-auto rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md"
            >
              <DropdownMenuItem
                v-for="parent in overflow"
                :key="parent.id"
                as-child
              >
                <a
                  :href="folderHref(parent.id)"
                  class="block rounded-sm px-2 py-1.5 wrap-anywhere outline-none data-highlighted:bg-accent"
                  @click="followFolder($event, parent.id)"
                >{{ parent.name }}</a>
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenuRoot>
        <ChevronRight
          v-if="overflow.length"
          class="size-4 shrink-0 text-muted-foreground"
        />
        <template
          v-for="parent in visibleParents"
          :key="parent.id"
        >
          <a
            :href="folderHref(parent.id)"
            :title="parent.name"
            :data-drop-active="hoveredFolder === parent.id"
            class="truncate rounded-sm px-1.5 py-1 font-medium text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring data-[drop-active=true]:bg-primary/15 data-[drop-active=true]:ring-2 data-[drop-active=true]:ring-primary"
            @click="followFolder($event, parent.id)"
            @dragover="hoverFolder($event, parent.id, false)"
            @dragleave="leaveFolder($event, parent.id)"
            @drop="dropOnFolder($event, parent.id)"
          >{{ parent.name }}</a>
          <ChevronRight class="size-4 shrink-0 text-muted-foreground" />
        </template>
        <span
          aria-current="page"
          :title="locationName"
          class="truncate px-1 font-semibold"
        >{{ locationName }}</span>
        <FlowRowMenu
          v-if="currentFolder && auth.editor"
          :label="`Actions for folder ${currentFolder.name}`"
          :actions="folderActions(currentFolder)"
        />
      </nav>
      <p
        role="status"
        class="ms-auto tabular-nums text-muted-foreground"
      >
        <span
          v-if="locationReady && view === 'folders'"
          class="sr-only"
        >{{ locationName }}: </span>
        <template v-if="loading && !catalogueError && !unavailable">
          Loading flows…
        </template>
        <template v-else-if="locationReady && !listError">
          {{ flows.length }} {{ flows.length === 1 ? 'flow' : 'flows' }}
        </template>
      </p>
      <div
        v-if="auth.editor && selectedIds.size"
        class="flex flex-wrap items-center gap-2"
      >
        <p
          role="status"
          class="font-medium tabular-nums"
        >
          {{ selectedIds.size }} selected
        </p>
        <Button
          size="sm"
          :disabled="selectionLocked"
          @click="openBulkMove"
        >
          <FolderInput /> Move to folder
        </Button>
        <Button
          size="sm"
          variant="outline"
          :disabled="selectionLocked || transferBusy"
          @click="exportSelectedFlows"
        >
          <Download /> {{ version === 'published' ? 'Export draft bundle' : 'Export bundle' }}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          :disabled="dialogBusy"
          @click="selectedIds.clear()"
        >
          Clear selection
        </Button>
      </div>
    </div>
    <Table
      v-if="locationReady"
      :aria-busy="loading"
    >
      <TableHeader>
        <TableRow>
          <TableHead
            v-if="auth.editor"
            class="w-10 text-center"
          >
            <input
              type="checkbox"
              aria-label="Select all visible flows"
              class="size-4 align-middle accent-primary focus-visible:ring-2 disabled:opacity-50"
              :checked="allVisibleSelected"
              :indeterminate.prop="selectedIds.size > 0 && !allVisibleSelected"
              :disabled="selectionLocked || !visibleIds.size"
              @change="toggleVisibleSelection"
            >
          </TableHead>
          <TableHead>Name</TableHead>
          <TableHead class="w-px">
            Tags
          </TableHead>
          <TableHead>Active</TableHead>
          <TableHead>{{ activity !== 'off' ? 'Last execution started' : 'Last run' }}</TableHead>
          <TableHead>Updated</TableHead>
          <TableHead class="w-12">
            <span class="sr-only">Actions</span>
          </TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        <TableRow
          v-for="folder in children"
          :key="`folder:${folder.id}`"
          class="bg-muted/35 data-[drop-active=true]:bg-primary/15 data-[drop-active=true]:outline data-[drop-active=true]:-outline-offset-1 data-[drop-active=true]:outline-primary"
          :data-drop-active="hoveredFolder === folder.id"
          @dragover="hoverFolder($event, folder.id, false)"
          @dragleave="leaveFolder($event, folder.id)"
          @drop="dropOnFolder($event, folder.id)"
        >
          <TableCell v-if="auth.editor" />
          <TableCell :colspan="5">
            <div class="flex items-center gap-2">
              <FlowDragHandle
                v-if="auth.editor"
                :label="`Drag folder ${folder.name}`"
                :enabled="!movingItem && !loading"
                @dragstart="startDrag($event, { kind: 'folder', id: folder.id, name: folder.name, parentId: folder.parentId })"
                @dragend="endDrag"
              />
              <a
                :href="folderHref(folder.id)"
                :data-folder-id="folder.id"
                :title="folder.name"
                class="inline-flex items-center gap-1.5 rounded-sm py-1 font-semibold hover:text-primary-text hover:underline focus-visible:ring-2 focus-visible:ring-ring"
                @click="followFolder($event, folder.id)"
              >
                <FolderClosed class="size-4 text-muted-foreground" />
                <span class="max-w-72 truncate 2xl:max-w-lg">{{ folder.name }}</span>
                <ChevronRight class="size-3.5 text-muted-foreground" />
              </a>
              <small
                v-if="!folder.hasContents"
                class="text-muted-foreground"
              >Empty folder</small>
            </div>
          </TableCell>
          <TableCell class="text-right">
            <FlowRowMenu
              v-if="auth.editor"
              :label="`Actions for folder ${folder.name}`"
              :actions="folderActions(folder)"
            />
          </TableCell>
        </TableRow>
        <template
          v-for="flow in flows"
          :key="flow.id"
        >
          <TableRow
            class="data-[selected=true]:bg-primary/10"
            :data-selected="auth.editor && selectedIds.has(flow.id) ? true : undefined"
          >
            <TableCell
              v-if="auth.editor"
              class="text-center"
            >
              <input
                type="checkbox"
                :aria-label="`Select flow ${flow.name}`"
                class="size-4 align-middle accent-primary focus-visible:ring-2 disabled:opacity-50"
                :checked="selectedIds.has(flow.id)"
                :disabled="selectionLocked"
                @change="toggle(selectedIds, flow.id)"
              >
            </TableCell>
            <TableCell>
              <div class="flex items-center gap-2">
                <FlowDragHandle
                  v-if="auth.editor && view === 'folders'"
                  :label="`Drag flow ${flow.name}`"
                  :enabled="!movingItem && !loading"
                  @dragstart="startDrag($event, { kind: 'flow', id: flow.id, name: flow.name, parentId: flow.folderId })"
                  @dragend="endDrag"
                />
                <RouterLink
                  :to="`/flows/${flow.id}`"
                  :title="flow.name"
                  class="inline-flex items-center gap-1.5 font-medium text-primary-text hover:underline"
                >
                  <FlowIcon :icon="flow.icon" />
                  <span class="max-w-72 truncate 2xl:max-w-lg">{{ flow.name }}</span>
                </RouterLink>
                <Button
                  v-if="flow.subflowCount"
                  size="sm"
                  variant="ghost"
                  :aria-label="`Sub-flows called by ${flow.name}`"
                  :aria-expanded="expandedFlows.has(flow.id)"
                  @click="toggle(expandedFlows, flow.id)"
                >
                  <ListTree />
                  {{ flow.subflowCount }} {{ flow.subflowCount === 1 ? 'sub-flow' : 'sub-flows' }}
                </Button>
                <span
                  v-else-if="version === 'published' && !flow.publishedVersion"
                  class="text-xs text-muted-foreground"
                >Not published</span>
                <span
                  v-if="view === 'flat' || (filtering && !filters.unfiled && (!folderId || includeSubfolders))"
                  :title="folderPath(flow.folderPath)"
                  class="max-w-40 truncate text-xs text-muted-foreground"
                >{{ folderPath(flow.folderPath) || 'Unfiled' }}</span>
              </div>
            </TableCell>
            <TableCell>
              <div
                v-if="flow.settings?.tags.length"
                class="flex items-center gap-1"
              >
                <Badge
                  v-for="tag in flow.settings.tags.slice(0, visibleTagCount)"
                  :key="tag"
                  as="button"
                  type="button"
                  variant="outline"
                  class="max-w-32 hover:bg-muted"
                  :aria-label="`Filter by tag ${tag}`"
                  :title="tag"
                  @click="filterTag(tag)"
                >
                  <span class="truncate">{{ tag }}</span>
                </Badge>
                <DropdownMenuRoot
                  v-if="flow.settings.tags.length > visibleTagCount"
                  :modal="false"
                >
                  <DropdownMenuTrigger as-child>
                    <Badge
                      as="button"
                      type="button"
                      variant="outline"
                      class="text-muted-foreground hover:bg-muted"
                      :aria-label="`More tags for ${flow.name}`"
                    >
                      +{{ flow.settings.tags.length - visibleTagCount }}
                    </Badge>
                  </DropdownMenuTrigger>
                  <DropdownMenuPortal>
                    <DropdownMenuContent
                      :side-offset="4"
                      :collision-padding="8"
                      class="z-50 max-h-(--reka-dropdown-menu-content-available-height) min-w-32 max-w-72 overflow-y-auto rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md"
                    >
                      <DropdownMenuItem
                        v-for="tag in flow.settings.tags.slice(visibleTagCount)"
                        :key="tag"
                        class="cursor-default rounded-sm px-2 py-1.5 wrap-anywhere outline-none data-highlighted:bg-accent"
                        @select="filterTag(tag)"
                      >
                        {{ tag }}
                      </DropdownMenuItem>
                    </DropdownMenuContent>
                  </DropdownMenuPortal>
                </DropdownMenuRoot>
              </div>
            </TableCell>
            <TableCell>
              <Badge :variant="flow.enabled ? 'default' : 'secondary'">
                {{ flow.enabled ? 'active' : 'inactive' }}
              </Badge>
            </TableCell>
            <TableCell>
              <span
                v-if="activity !== 'off'"
                class="text-sm text-muted-foreground"
              >{{ activityLabel(flow) }}</span>
              <span
                v-else-if="flow.lastRun"
                class="inline-flex items-center gap-2"
              >
                <StatusBadge :status="flow.lastRun.status" />
                <small class="text-muted-foreground">{{ formatTime(flow.lastRun.at) }}</small>
              </span>
              <span
                v-else
                class="text-muted-foreground"
              >No retained runs</span>
            </TableCell>
            <TableCell>{{ formatTime(flow.updatedAt) }}</TableCell>
            <TableCell class="text-right">
              <FlowRowMenu
                :label="`Actions for flow ${flow.name}`"
                :actions="flowActions(flow)"
              />
            </TableCell>
          </TableRow>
          <FlowSubflowRows
            v-if="flow.subflowCount && expandedFlows.has(flow.id)"
            :ancestors="[flow.id]"
            :selection-column="auth.editor"
            :indent="1"
            :pages="pages"
            :load="loadBranch"
          />
        </template>
        <TableEmpty
          v-if="!loading && !listError && !flows.length && (filtering || !children.length)"
          :colspan="columnCount"
        >
          <template v-if="filtering">
            No matching flows.
          </template>
          <template v-else-if="currentFolder?.hasContents">
            No visible flows. Check Archive for flows in this folder.
          </template>
          <template v-else>
            {{ currentFolder ? 'This folder is empty.' : 'No flows yet.' }}
          </template>
        </TableEmpty>
      </TableBody>
    </Table>

    <FlowFolderDialog
      v-model:name="folderName"
      v-model:parent="selectedFolder"
      :open="dialog?.kind === 'folder'"
      :folders="dialogFolders"
      :editing="dialog?.kind === 'folder' && !!dialog.folder"
      :busy="dialogBusy"
      :error="dialogError"
      @update:open="(open) => { if (!open && dialog?.kind === 'folder') dialog = undefined }"
      @save="saveDialog"
    />
    <Dialog
      :open="!!dialog && dialog.kind !== 'folder'"
      @update:open="(open) => { if (!open && !dialogBusy) dialog = undefined }"
    >
      <DialogContent class="max-h-[calc(100dvh-2rem)] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{{ dialogTitle }}</DialogTitle>
          <DialogDescription v-if="dialog?.kind === 'move'">
            Choose a folder for {{ dialog.flow.name }}.
          </DialogDescription>
          <DialogDescription v-else-if="dialog?.kind === 'bulk-move'">
            Choose a destination for {{ dialog.ids.length }} {{ dialog.ids.length === 1 ? 'flow' : 'flows' }}.
          </DialogDescription>
          <DialogDescription v-else-if="dialog?.kind === 'tags'">
            Tag changes for {{ dialog.flow.name }} are saved to its draft and appear here immediately.
          </DialogDescription>
          <DialogDescription v-else-if="dialog?.kind === 'icon'">
            Choose the icon shown next to {{ dialog.flow.name }}.
          </DialogDescription>
          <DialogDescription v-else>
            Find flows with all selected tags, or show just untagged flows.
          </DialogDescription>
        </DialogHeader>
        <form
          class="space-y-4"
          @submit.prevent="saveDialog"
        >
          <FolderPicker
            v-if="dialog?.kind === 'move'"
            v-model="selectedFolder"
            :folders="folders"
            aria-label="Destination folder"
          />
          <SimpleSelect
            v-else-if="dialog?.kind === 'bulk-move'"
            v-model="bulkDestination"
            :options="folderOptions"
            :disabled="dialogBusy"
            aria-label="Destination folder"
            placeholder="Choose a destination…"
          />
          <IconPicker
            v-else-if="dialog?.kind === 'icon'"
            v-model="selectedIcon"
            label="Flow icon"
            search-label="Search flow icons"
            default-label="Default flow icon"
            fallback="workflow"
            :load-choices="loadFlowIconChoices"
            :disabled="dialogBusy"
          />
          <template v-else>
            <TagPicker
              v-model="selectedTags"
              :suggestions="knownTags"
              :existing-only="dialog?.kind === 'filter-tags'"
              :disabled="dialog?.kind === 'filter-tags' && selectUntagged"
            />
            <label
              v-if="dialog?.kind === 'filter-tags'"
              class="flex items-center gap-2 text-sm"
            >
              <input
                v-model="selectUntagged"
                type="checkbox"
              >
              Untagged
            </label>
          </template>
          <p
            v-if="dialogError"
            role="alert"
            class="text-sm text-destructive"
          >
            {{ dialogError }}
          </p>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              :disabled="dialogBusy"
              @click="dialog = undefined"
            >
              Cancel
            </Button>
            <Button
              type="submit"
              :disabled="dialogBusy || (dialog?.kind === 'bulk-move' && !canMoveSelection)"
            >
              <template v-if="dialog?.kind === 'bulk-move'">
                {{ dialogBusy ? 'Moving…' : `Move ${dialog.ids.length} ${dialog.ids.length === 1 ? 'flow' : 'flows'}` }}
              </template>
              <template v-else>
                {{ dialog?.kind === 'filter-tags' ? 'Apply filters' : 'Save' }}
              </template>
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </section>
</template>
