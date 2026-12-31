import type { LocationQuery, LocationQueryRaw } from 'vue-router'

import { FlowActivityFilter, FlowVersionView, SubflowRole, type FlowDirectoryFilters, type FlowListState } from '@/gen/wormation/v1/flow_pb'

const stateKeys = ['view', 'version', 'q', 'folder', 'subfolders', 'status', 'role', 'tag', 'untagged', 'activity', 'days', 'mode']

export function hasFlowListQuery(query: LocationQuery): boolean {
  return stateKeys.some((key) => Object.hasOwn(query, key))
}

type FolderSelection = { kind: 'root' | 'unfiled' | 'invalid'; id: '' } | { kind: 'folder'; id: string }

export function folderSelection(value: LocationQuery['folder'] | undefined): FolderSelection {
  if (value === undefined || value === 'all') return { kind: 'root', id: '' }
  if (value === 'unfiled') return { kind: 'unfiled', id: '' }
  if (typeof value === 'string' && /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(value)) {
    return { kind: 'folder', id: value.toLowerCase() }
  }
  return { kind: 'invalid', id: '' }
}

export function folderTrail<T extends { id: string; parentId: string }>(id: string, catalogue: ReadonlyMap<string, T>): T[] | undefined {
  const trail: T[] = []
  const seen = new Set<string>()
  while (id) {
    const folder = catalogue.get(id)
    if (!folder || seen.has(id)) return undefined
    seen.add(id)
    trail.push(folder)
    id = folder.parentId
  }
  return trail.reverse()
}

export function hasFlowCriteria(filters: FlowDirectoryFilters) {
  return !!filters.search.trim() || filters.active !== undefined || filters.tags.length > 0 || filters.untagged
    || filters.subflowRole !== SubflowRole.UNSPECIFIED || filters.activity !== FlowActivityFilter.UNSPECIFIED
}

export function directoryRequest(filters: FlowDirectoryFilters, { flat, browseSubfolders }: Pick<FlowListState, 'flat' | 'browseSubfolders'>) {
  if (flat || filters.unfiled) return filters
  const includeSubfolders = hasFlowCriteria(filters) ? filters.includeSubfolders : browseSubfolders
  // The API treats an omitted folder ID as all folders unless unfiled is set.
  return { ...filters, includeSubfolders, unfiled: !filters.folderId && !includeSubfolders }
}

export function flowListQuery(state: FlowListState, mayReadExecutions: boolean): LocationQueryRaw {
  const filters = state.filters
  // Keep the choice even while All folders or Unfiled hides the checkbox.
  const subfolders = state.browseSubfolders ? 'yes' : filters?.includeSubfolders === false ? 'no' : undefined
  let activity: string | undefined
  if (mayReadExecutions && filters) {
    if (filters.activity === FlowActivityFilter.NEVER) activity = 'never'
    else if (filters.activity === FlowActivityFilter.IDLE) activity = 'idle'
    else if (filters.includeActivity) activity = 'all'
  }
  return {
    view: state.flat ? 'flat' : undefined,
    version: filters?.version === FlowVersionView.PUBLISHED ? 'published' : undefined,
    q: filters?.search || undefined,
    folder: filters?.unfiled ? 'unfiled' : filters?.folderId || undefined,
    subfolders,
    status: filters?.active === undefined ? undefined : filters.active ? 'active' : 'inactive',
    role: filters?.subflowRole === SubflowRole.CALLER ? 'caller' : filters?.subflowRole === SubflowRole.CALLABLE ? 'callable' : undefined,
    tag: filters?.tags.length ? [...filters.tags].sort() : undefined,
    untagged: filters?.untagged ? 'yes' : undefined,
    activity,
    days: activity === 'idle' && (filters?.idleDays === 30 || filters?.idleDays === 180) ? String(filters.idleDays) : undefined,
    mode: activity && filters?.productionOnly ? 'production' : undefined,
  }
}
