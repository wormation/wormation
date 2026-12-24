<script setup lang="ts">
import { FolderInput, FolderPlus, Pencil, Plus, Trash2 } from '@lucide/vue'
import { useEventListener, useStorage } from '@vueuse/core'
import { computed, onBeforeUnmount, reactive, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import { errorMessage, loadTableIconChoices, tableClient } from '@/api/client'
import IconPicker from '@/components/IconPicker.vue'
import SegmentedControl from '@/components/SegmentedControl.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import { useConfirm } from '@/composables/useConfirm'
import { registerQuickActions } from '@/composables/useQuickActions'
import FlowDirectoryFolderRow from '@/flow/FlowDirectoryFolderRow.vue'
import FlowDragHandle from '@/flow/FlowDragHandle.vue'
import FlowFolderDialog from '@/flow/FlowFolderDialog.vue'
import FlowRowMenu, { type RowAction } from '@/flow/FlowRowMenu.vue'
import FolderPicker from '@/flow/FolderPicker.vue'
import { directoryIndent, folderPath, groupBy } from '@/flow/directory'
import { useDirectoryDrag, type DirectoryItem } from '@/flow/useDirectoryDrag'
import type { InternalTable, InternalTableFolder } from '@/gen/wormation/v1/table_pb'
import { useAuthStore } from '@/stores/auth'
import TableIcon from '@/tables/TableIcon.vue'
import { tableLocation } from '@/tables/tableChoices'

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const confirm = useConfirm()
const tables = ref<InternalTable[]>([])
const folders = ref<InternalTableFolder[]>([])
const error = ref('')
const loading = ref(true)
const refreshing = ref(false)
const busy = ref(false)
const dialog = ref<
  | { kind: 'table'; folderId: string }
  | { kind: 'folder'; folder?: InternalTableFolder }
  | { kind: 'move'; table: InternalTable }
>()
const name = ref('')
const icon = ref<string>()
const destination = ref('')
const dialogError = ref('')

const viewOptions = [{ value: 'folders', label: 'Folders' }, { value: 'flat', label: 'Flat list' }]
const view = computed({
  get: () => route.query.view === 'flat' ? 'flat' : 'folders',
  set: (value) => { void router.push({ query: { ...route.query, view: value === 'flat' ? 'flat' : undefined } }) },
})
const search = computed({
  get: () => typeof route.query.q === 'string' ? route.query.q : '',
  set: (value) => { void router.replace({ query: { ...route.query, q: value || undefined } }) },
})
const query = computed(() => search.value.trim().toLowerCase())
const sessionKey = computed(() => `${auth.user?.tenantId}:${auth.user?.id}`)
const directorySession = computed(() =>
  auth.loggedIn && !auth.switchingTenant && !auth.tenantContextStale ? sessionKey.value : undefined,
)
const unfiled = 'unfiled'
const expanded = useStorage<string[]>(() => `wormation.tableList.expandedFolders:${sessionKey.value}`, [unfiled], undefined, {
  writeDefaults: false,
})
const collapsedDuringSearch = reactive(new Set<string>())
watch(query, () => collapsedDuringSearch.clear())

function isExpanded(id: string) {
  return query.value ? !collapsedDuringSearch.has(id) : expanded.value.includes(id)
}

function setExpanded(id: string, value: boolean) {
  if (query.value) {
    if (value) collapsedDuringSearch.delete(id)
    else collapsedDuringSearch.add(id)
    return
  }
  if (value && !expanded.value.includes(id)) expanded.value = [...expanded.value, id]
  if (!value) expanded.value = expanded.value.filter((entry) => entry !== id)
}

const foldersById = computed(() => new Map(folders.value.map((folder) => [folder.id, folder])))
function tablePath({ folderId }: { folderId?: string }) {
  return tableLocation(folderId, foldersById.value.get(folderId ?? '')?.path)
}

function isWithin(id: string, ancestor: string) {
  for (let folder = foldersById.value.get(id); folder; folder = foldersById.value.get(folder.parentId)) {
    if (folder.id === ancestor) return true
  }
  return false
}

function sortedByName<T extends { id: string; name: string }>(items: readonly T[]): T[] {
  return [...items].sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase())
    || a.name.localeCompare(b.name) || a.id.localeCompare(b.id))
}

const matchingTables = computed(() => sortedByName(tables.value.filter((table) =>
  table.name.toLowerCase().includes(query.value) || tablePath(table).toLowerCase().includes(query.value),
)))
const visibleFolders = computed(() => {
  const visible = new Set<string>()
  function includeAncestors(id: string) {
    while (id && !visible.has(id)) {
      visible.add(id)
      id = foldersById.value.get(id)?.parentId ?? ''
    }
  }
  for (const folder of folders.value) {
    if (folderPath(folder.path).toLowerCase().includes(query.value)) includeAncestors(folder.id)
  }
  for (const table of matchingTables.value) includeAncestors(table.folderId ?? unfiled)
  return visible
})

type DirectoryRow =
  | { kind: 'folder'; id: string; depth: number; folder?: InternalTableFolder }
  | { kind: 'table'; id: string; depth: number; table: InternalTable }

const rows = computed(() => {
  const result: DirectoryRow[] = []
  if (view.value === 'flat') {
    return matchingTables.value.map((table): DirectoryRow => ({ kind: 'table', id: table.id, depth: 0, table }))
  }
  const children = groupBy(sortedByName(folders.value).filter((folder) => visibleFolders.value.has(folder.id)), (folder) => folder.parentId)
  const placements = groupBy(matchingTables.value, (table) => table.folderId ?? unfiled)
  function appendTables(id: string, depth: number) {
    for (const table of placements.get(id) ?? []) result.push({ kind: 'table', id: table.id, depth, table })
  }
  function appendFolders(parent: string, depth: number) {
    for (const folder of children.get(parent) ?? []) {
      result.push({ kind: 'folder', id: folder.id, depth, folder })
      if (isExpanded(folder.id)) {
        appendFolders(folder.id, depth + 1)
        appendTables(folder.id, depth + 1)
      }
    }
  }
  appendFolders('', 0)
  if (!query.value || visibleFolders.value.has(unfiled) || draggedItem.value) {
    result.push({ kind: 'folder', id: unfiled, depth: 0 })
    if (isExpanded(unfiled)) appendTables(unfiled, 1)
  }
  return result
})

let session = new AbortController()
let read: AbortController | undefined

async function refresh(scope = session) {
  if (scope.signal.aborted) return
  read?.abort()
  const request = new AbortController()
  read = request
  refreshing.value = true
  try {
    const response = await tableClient.listTables({ includeFolders: true }, { signal: request.signal })
    if (!request.signal.aborted && !scope.signal.aborted) {
      tables.value = response.tables
      folders.value = response.folders
    }
  } catch (failure) {
    if (!request.signal.aborted && !scope.signal.aborted && !error.value) error.value = errorMessage(failure)
  } finally {
    if (!request.signal.aborted && !scope.signal.aborted) {
      loading.value = false
      refreshing.value = false
    }
  }
}

const enabled = () => !!directorySession.value && auth.administrator && view.value === 'folders' && !busy.value && !refreshing.value
type TableDirectoryItem = DirectoryItem<'table' | 'folder'>
const { draggedItem, hoveredFolder, startDrag, endDrag, hoverFolder, leaveFolder, dropOnFolder } = useDirectoryDrag({
  enabled,
  canDrop: (item: TableDirectoryItem, target) => {
    const parent = target === unfiled ? '' : target
    return parent !== item.parentId && (item.kind !== 'folder' || !isWithin(parent, item.id))
  },
  isExpanded,
  expand: (id) => setExpanded(id, true),
  move: (item, target) => mutate(async (scope) => {
    const folderId = target === unfiled ? '' : target
    if (item.kind === 'folder') {
      await tableClient.saveTableFolder({ folderId: item.id, parentId: folderId }, { signal: scope.signal })
    } else {
      await tableClient.moveTable({ tableId: item.id, folderId }, { signal: scope.signal })
    }
    await refreshAndReveal(scope, folderId, item.kind === 'table')
  }),
})

watch(directorySession, (current) => {
  session.abort()
  read?.abort()
  session = new AbortController()
  endDrag()
  dialog.value = undefined
  tables.value = []
  folders.value = []
  collapsedDuringSearch.clear()
  error.value = ''
  busy.value = false
  loading.value = true
  if (current) void refresh()
}, { immediate: true, flush: 'sync' })

onBeforeUnmount(() => {
  session.abort()
  read?.abort()
})
useEventListener('keydown', (event) => {
  if (event.key === 'Escape' && draggedItem.value) {
    event.preventDefault()
    endDrag()
  }
})

const folderChoices = computed(() => {
  const current = dialog.value?.kind === 'folder' ? dialog.value.folder : undefined
  return current ? folders.value.filter((folder) => !isWithin(folder.id, current.id)) : folders.value
})
const canSave = computed(() => {
  const current = dialog.value
  if (!current || busy.value) return false
  if (current.kind === 'move') {
    const table = tables.value.find((table) => table.id === current.table.id)
    return !!table && (table.folderId ?? '') !== destination.value
  }
  if (current.kind === 'table' && current.folderId && !foldersById.value.has(current.folderId)) return false
  return !!name.value.trim()
})

function openDialog(next: NonNullable<typeof dialog.value>) {
  if (!directorySession.value || busy.value) return
  name.value = next.kind === 'folder' ? next.folder?.name ?? '' : ''
  icon.value = undefined
  dialogError.value = ''
  dialog.value = next
}

function openFolder(parentId = '', folder?: InternalTableFolder) {
  if (busy.value) return
  destination.value = parentId
  openDialog({ kind: 'folder', folder })
}

function openMove(table: InternalTable) {
  if (busy.value) return
  destination.value = table.folderId ?? ''
  openDialog({ kind: 'move', table })
}

registerQuickActions('Table list actions', [
  { id: 'new-table', label: 'New table', available: () => auth.administrator, run: () => openDialog({ kind: 'table', folderId: '' }) },
  { id: 'new-table-folder', label: 'New folder', available: () => auth.administrator, run: () => openFolder() },
])

function closeDialog(open: boolean) {
  if (!open && !busy.value) dialog.value = undefined
}

async function mutate(action: (scope: AbortController) => Promise<void>, inDialog = false) {
  if (!directorySession.value || busy.value || !auth.administrator) return
  const scope = session
  busy.value = true
  error.value = ''
  dialogError.value = ''
  try {
    await action(scope)
  } catch (failure) {
    if (scope.signal.aborted) return
    const message = errorMessage(failure)
    if (inDialog) dialogError.value = message
    else error.value = message
    await refresh(scope)
    if (!scope.signal.aborted && destination.value && !foldersById.value.has(destination.value)) destination.value = ''
  } finally {
    if (!scope.signal.aborted) busy.value = false
  }
}

async function refreshAndReveal(scope: AbortController, parentId: string, unfiledAllowed = true) {
  await refresh(scope)
  if (scope.signal.aborted) return
  const target = parentId || (unfiledAllowed ? unfiled : '')
  if (query.value && !visibleFolders.value.has(target)) return
  for (let id = target; id; id = foldersById.value.get(id)?.parentId ?? '') setExpanded(id, true)
}

function saveDialog() {
  const current = dialog.value
  if (!current || !canSave.value) return
  return mutate(async (scope) => {
    const options = { signal: scope.signal }
    if (current.kind === 'table') {
      const { schema } = await tableClient.editTable({
        change: { case: 'createTable', value: { name: name.value, icon: icon.value, folderId: current.folderId || undefined } },
      }, options)
      if (!scope.signal.aborted && schema?.table) {
        dialog.value = undefined
        await router.push({ name: 'internal-table', params: { id: schema.table.id } })
      }
      return
    }
    const parentId = destination.value
    if (current.kind === 'folder') {
      await tableClient.saveTableFolder({ folderId: current.folder?.id, parentId, name: name.value }, options)
    } else {
      await tableClient.moveTable({ tableId: current.table.id, folderId: parentId }, options)
    }
    if (scope.signal.aborted) return
    dialog.value = undefined
    await refreshAndReveal(scope, parentId, current.kind === 'move')
  }, true)
}

async function deleteFolder(folder: InternalTableFolder) {
  const scope = session
  const accepted = await confirm({
    title: 'Delete folder?',
    message: `Delete the empty folder “${folder.name}”?`,
    confirmLabel: 'Delete folder',
    destructive: true,
  })
  if (!accepted || scope.signal.aborted) return
  await mutate(async (current) => {
    await tableClient.deleteTableFolder({ folderId: folder.id }, { signal: current.signal })
    if (current.signal.aborted) return
    expanded.value = expanded.value.filter((id) => id !== folder.id)
    await refresh(current)
  })
}

function folderActions(folder: InternalTableFolder): RowAction[] {
  const actions: RowAction[] = [
    { label: 'New subfolder', icon: FolderPlus, run: () => openFolder(folder.id), disabled: busy.value },
    { label: 'New table', icon: Plus, run: () => openDialog({ kind: 'table', folderId: folder.id }), disabled: busy.value },
    { label: 'Edit folder', icon: Pencil, run: () => openFolder(folder.parentId, folder), disabled: busy.value },
  ]
  if (!folder.hasContents) actions.push({ label: 'Delete folder', icon: Trash2, run: () => deleteFolder(folder), destructive: true, disabled: busy.value })
  return actions
}
</script>

<template>
  <section class="space-y-4 p-5">
    <header class="flex flex-wrap items-center justify-between gap-3">
      <div>
        <h1 class="text-2xl font-semibold">
          Tables
        </h1>
        <p class="text-sm text-muted-foreground">
          Manage structured data shared by people and workflows in this tenant.
        </p>
      </div>
      <div
        v-if="auth.administrator"
        class="flex flex-wrap gap-2"
      >
        <Button
          variant="outline"
          :disabled="busy"
          @click="openFolder()"
        >
          <FolderPlus /> New folder
        </Button>
        <Button
          :disabled="busy"
          @click="openDialog({ kind: 'table', folderId: '' })"
        >
          <Plus /> New table
        </Button>
      </div>
    </header>
    <div class="flex flex-wrap items-center justify-between gap-3">
      <Input
        v-model="search"
        class="max-w-sm"
        type="search"
        maxlength="100"
        aria-label="Search tables and folders"
        placeholder="Search tables and folders"
      />
      <SegmentedControl
        v-model="view"
        :options="viewOptions"
        aria-label="Table list view"
      />
    </div>
    <p
      v-if="error"
      role="alert"
      class="text-sm text-destructive"
    >
      {{ error }}
    </p>
    <p
      v-if="loading"
      class="text-sm text-muted-foreground"
    >
      Loading tables…
    </p>
    <p
      v-else-if="!rows.length"
      class="text-sm text-muted-foreground"
    >
      {{ query ? 'No matching tables or folders.' : 'No internal tables yet.' }}
    </p>
    <Table
      v-else
      class="rounded-md border"
    >
      <TableHeader>
        <TableRow>
          <TableHead>Name</TableHead>
          <TableHead v-if="view === 'flat'">
            Folder
          </TableHead>
          <TableHead class="w-12">
            <span class="sr-only">Actions</span>
          </TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        <template
          v-for="row in rows"
          :key="`${row.kind}:${row.id}`"
        >
          <FlowDirectoryFolderRow
            v-if="row.kind === 'folder'"
            :name="row.folder?.name ?? 'Unfiled'"
            :depth="row.depth"
            :expanded="isExpanded(row.id)"
            :drop-active="hoveredFolder === row.id"
            :hint="row.folder?.hasContents === false ? 'Empty folder' : undefined"
            @toggle="setExpanded(row.id, !isExpanded(row.id))"
            @dragover="hoverFolder($event, row.id, true)"
            @dragleave="leaveFolder($event, row.id)"
            @drop="dropOnFolder($event, row.id)"
          >
            <template #handle>
              <FlowDragHandle
                v-if="auth.administrator && row.folder"
                :label="`Drag folder ${row.folder.name}`"
                :enabled="enabled()"
                @dragstart="startDrag($event, { kind: 'folder', id: row.id, name: row.folder.name, parentId: row.folder.parentId })"
                @dragend="endDrag"
              />
            </template>
            <template #actions>
              <FlowRowMenu
                v-if="auth.administrator && row.folder"
                :label="`Actions for folder ${row.folder.name}`"
                :actions="folderActions(row.folder)"
              />
            </template>
          </FlowDirectoryFolderRow>
          <TableRow v-else>
            <TableCell :style="{ paddingInlineStart: directoryIndent(row.depth) }">
              <div class="flex items-center gap-2">
                <FlowDragHandle
                  v-if="auth.administrator && view === 'folders'"
                  :label="`Drag table ${row.table.name}`"
                  :enabled="enabled()"
                  @dragstart="startDrag($event, { kind: 'table', id: row.id, name: row.table.name, parentId: row.table.folderId ?? '' })"
                  @dragend="endDrag"
                />
                <RouterLink
                  class="inline-flex items-center gap-1.5 font-medium text-primary-text hover:underline"
                  :to="{ name: 'internal-table', params: { id: row.table.id } }"
                >
                  <TableIcon
                    :icon="row.table.icon"
                    class="size-4 text-muted-foreground"
                  />
                  {{ row.table.name }}
                </RouterLink>
              </div>
            </TableCell>
            <TableCell
              v-if="view === 'flat'"
              class="text-muted-foreground"
            >
              {{ tablePath(row.table) }}
            </TableCell>
            <TableCell class="text-right">
              <FlowRowMenu
                v-if="auth.administrator"
                :label="`Actions for table ${row.table.name}`"
                :actions="[{ label: 'Move to folder', icon: FolderInput, run: () => openMove(row.table), disabled: busy }]"
              />
            </TableCell>
          </TableRow>
        </template>
      </TableBody>
    </Table>
    <FlowFolderDialog
      v-model:name="name"
      v-model:parent="destination"
      :open="dialog?.kind === 'folder'"
      :folders="folderChoices"
      :editing="dialog?.kind === 'folder' && !!dialog.folder"
      :busy="busy"
      :error="dialogError"
      @update:open="closeDialog"
      @save="saveDialog"
    />
    <Dialog
      :open="dialog?.kind === 'table' || dialog?.kind === 'move'"
      @update:open="closeDialog"
    >
      <DialogContent class="max-h-[calc(100dvh-2rem)] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{{ dialog?.kind === 'move' ? 'Move to folder' : 'New table' }}</DialogTitle>
          <DialogDescription v-if="dialog?.kind === 'move'">
            Choose a destination for “{{ dialog.table.name }}”.
          </DialogDescription>
          <DialogDescription v-else>
            Start with an empty table and add columns when you need them.
          </DialogDescription>
        </DialogHeader>
        <form
          class="flex flex-col gap-4"
          @submit.prevent="saveDialog"
        >
          <template v-if="dialog?.kind === 'table'">
            <p class="text-sm wrap-anywhere">
              Folder: {{ tablePath(dialog) }}
            </p>
            <Input
              v-model="name"
              aria-label="Table name"
              placeholder="Table name"
              maxlength="100"
              :disabled="busy"
              required
            />
            <IconPicker
              v-model="icon"
              label="Table icon"
              search-label="Search table icons"
              default-label="Default table icon"
              fallback="table-2"
              :load-choices="loadTableIconChoices"
              :disabled="busy"
            />
          </template>
          <FolderPicker
            v-else
            v-model="destination"
            :folders="folders"
            aria-label="Destination folder"
            :disabled="busy"
          />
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
              :disabled="busy"
              @click="closeDialog(false)"
            >
              Cancel
            </Button>
            <Button
              type="submit"
              :disabled="!canSave"
            >
              {{ dialog?.kind === 'move' ? 'Move' : 'Save' }}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </section>
</template>
