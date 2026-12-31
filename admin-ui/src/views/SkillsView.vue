<script setup lang="ts">
import { Archive, ArchiveRestore, FileText, FolderInput, FolderPlus, Pencil, Plus, Trash2, Upload } from '@lucide/vue'
import { computed, nextTick, ref, useTemplateRef, watch } from 'vue'
import { useRoute, useRouter, type LocationQueryRaw } from 'vue-router'
import { toast } from 'vue-sonner'
import { credentialClient, errorMessage } from '@/api/client'
import SegmentedControl from '@/components/SegmentedControl.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import AiDirectory from '@/components/ai/AiDirectory.vue'
import { TableCell, TableRow } from '@/components/ui/table'
import { useConfirm } from '@/composables/useConfirm'
import { useLibraryPage } from '@/composables/useLibraryPage'
import { folderPath } from '@/flow/directory'
import FlowDragHandle from '@/flow/FlowDragHandle.vue'
import FlowFolderDialog from '@/flow/FlowFolderDialog.vue'
import FolderPicker from '@/flow/FolderPicker.vue'
import FolderRow from '@/flow/FolderRow.vue'
import FolderTrail from '@/flow/FolderTrail.vue'
import { folderSelection, folderTrail } from '@/flow/listViewState'
import { formatTime } from '@/flow/runview'
import FlowRowMenu, { type RowAction } from '@/flow/FlowRowMenu.vue'
import { useDirectoryDrag, type DirectoryItem } from '@/flow/useDirectoryDrag'
import type { AgentSkillFolder, AgentSkillSummary } from '@/gen/wormation/v1/credential_pb'
import { notifyError } from '@/lib/errorNotifications'
import { useAuthStore } from '@/stores/auth'

type Item = DirectoryItem<'skill' | 'folder'>
type SkillDialog = { kind: 'folder'; folder?: AgentSkillFolder } | { kind: 'move'; skill: AgentSkillSummary }

const confirm = useConfirm()
const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const directory = useTemplateRef('directory')
const queryText = (key: string) => typeof route.query[key] === 'string' ? route.query[key] : ''
const search = ref(queryText('q'))
const archived = ref(queryText('archived') === '1')
const busy = ref(false)

const viewOptions = [{ value: 'folders', label: 'Folders' }, { value: 'flat', label: 'Flat list' }]
const view = computed({
  get: () => queryText('view') === 'flat' ? 'flat' : 'folders',
  set: value => { void setQuery({ view: value === 'flat' ? 'flat' : undefined }) },
})
const flat = computed(() => view.value === 'flat')
const selection = computed(() => folderSelection(route.query.folder))
const folderId = computed(() => flat.value ? '' : selection.value.id)
const includeSubfolders = computed(() => queryText('subfolders') !== 'no')
const filtering = computed(() => !!search.value.trim() || archived.value)

/** Changing what is listed also forgets which row to return to. */
function setQuery(changes: LocationQueryRaw, replace = false) {
  const target = { name: 'skills', query: { ...route.query, ...changes }, state: { skillOrigin: null, skillOffset: null } }
  return replace ? router.replace(target) : router.push(target)
}
watch([search, archived], () => {
  if (search.value === queryText('q') && archived.value === (queryText('archived') === '1')) return
  void setQuery({ q: search.value || undefined, archived: archived.value ? '1' : undefined }, true)
})
// Back, Forward and links change the filters too.
watch(() => [queryText('q'), queryText('archived')], ([q, hidden]) => {
  if (route.name !== 'skills') return
  search.value = q
  archived.value = hidden === '1'
})

const { items, pending, error, load, restart, nextOffset } = useLibraryPage<AgentSkillSummary>(async (offset, signal) => {
  const { skills, more } = await credentialClient.listAgentSkills({
    search: search.value,
    archived: archived.value,
    offset,
    folderId: folderId.value,
    includeSubfolders: filtering.value && includeSubfolders.value,
    unfiled: !flat.value && !folderId.value && !filtering.value,
  }, { signal })
  return { items: skills, nextOffset: more ? offset + skills.length : undefined }
})

const folders = ref<AgentSkillFolder[]>([])
const ready = ref(false)
const folderError = ref('')
let folderRequest = 0
async function loadFolders() {
  const request = ++folderRequest
  folderError.value = ''
  try {
    const result = await credentialClient.listAgentSkillFolders({})
    if (request !== folderRequest) return
    folders.value = result.folders
    ready.value = true
  } catch (e) {
    if (request === folderRequest) folderError.value = errorMessage(e)
  }
}
const refresh = () => Promise.all([loadFolders(), restart()])

const foldersById = computed(() => new Map(folders.value.map(f => [f.id, f])))
const trail = computed(() => folderTrail(folderId.value, foldersById.value))
const unavailable = computed(() => ready.value && !flat.value
  && (selection.value.kind === 'invalid' || selection.value.kind === 'unfiled' || !trail.value))
const currentFolder = computed(() => trail.value?.at(-1))
const locationName = computed(() => currentFolder.value?.name ?? 'Skills')
const ancestors = computed(() => folderId.value ? [{ id: '', name: 'Skills' }, ...(trail.value?.slice(0, -1) ?? [])] : [])
const children = computed(() => flat.value || !ready.value || unavailable.value ? []
  : folders.value.filter(f => f.parentId === folderId.value).sort((a, b) => a.name.localeCompare(b.name)))
const rows = computed(() => ready.value && !unavailable.value ? items.value : [])
const emptyMessage = computed(() => currentFolder.value?.hasContents
  ? 'No active skills in this folder. Select Archived to see the others.'
  : currentFolder.value ? 'This folder is empty.'
    : 'Create a skill to share instructions and required tools across AI Agents.')

const folderQuery = (id: string) => ({ view: undefined, folder: id || undefined, subfolders: id ? route.query.subfolders : undefined })
const folderHref = (id: string) => router.resolve({ name: 'skills', query: { ...route.query, ...folderQuery(id) } }).href

function clear() {
  search.value = ''
  archived.value = false
}
watch(() => auth.user?.tenantId, () => {
  clear()
  dialog.value = undefined
  folders.value = []
  ready.value = false
  void loadFolders()
}, { flush: 'sync' })
// Runs after the search watcher, so this navigation wins and also drops the folder.
watch(() => auth.user?.tenantId, () => {
  if (route.name === 'skills') void router.replace({ name: 'skills' })
})

const listing = computed(() => JSON.stringify([
  auth.user?.tenantId, flat.value, folderId.value, includeSubfolders.value, search.value, archived.value,
]))
watch(listing, async (_, previous, cleanup) => {
  if (route.name !== 'skills') return
  if (previous !== undefined) {
    await restart()
    return
  }
  let cancelled = false
  cleanup(() => { cancelled = true })
  const { skillOrigin, skillOffset } = router.options.history.state
  await refresh()
  if (typeof skillOrigin !== 'string') return
  while (!cancelled && typeof skillOffset === 'number' && nextOffset.value && nextOffset.value <= skillOffset
    && !error.value && !items.value.some(s => s.id === skillOrigin)) {
    const offset = nextOffset.value
    await load(offset)
    if (offset === nextOffset.value) break
  }
  await nextTick()
  if (!cancelled) directory.value?.focusRow(skillOrigin)
}, { immediate: true })
watch(() => selection.value.id, (_, previous) => {
  if (route.name === 'skills' && ready.value && !flat.value) directory.value?.focusRow(previous)
}, { flush: 'post' })

function editor(id: string, index = 0, folder?: string, upload = false) {
  return {
    name: 'skill-editor', params: { id },
    query: folder ? { folder } : { ...route.query, q: search.value || undefined, archived: archived.value ? '1' : undefined },
    state: { skillOrigin: id, skillOffset: index, uploadSkill: upload },
  }
}

async function change(name: string) {
  const restore = archived.value
  if (!restore && !await confirm({ title: `Archive ${name}?`, message: 'Existing pins will keep working. You can restore the skill later.', confirmLabel: 'Archive' })) return
  busy.value = true
  try {
    if (restore) await credentialClient.restoreAgentSkill({ name })
    else await credentialClient.archiveAgentSkill({ name })
    toast.success(restore ? 'Skill restored' : 'Skill archived')
    await restart()
  } catch (e) { error.value = errorMessage(e) }
  finally { busy.value = false }
}

const dialog = ref<SkillDialog>()
const dialogError = ref('')
const folderName = ref('')
const destination = ref('')
function openDialog(next: SkillDialog, folder: string) {
  dialogError.value = ''
  folderName.value = next.kind === 'folder' ? next.folder?.name ?? '' : ''
  destination.value = folder
  dialog.value = next
}
function isWithin(id: string, ancestor: string) {
  const path = folderTrail(id, foldersById.value)
  return !path || path.some(f => f.id === ancestor)
}
const dialogFolders = computed(() => {
  const edited = dialog.value?.kind === 'folder' ? dialog.value.folder?.id : undefined
  return edited ? folders.value.filter(f => !isWithin(f.id, edited)) : folders.value
})

function moved(name: string, folder: string, kind: Item['kind']) {
  toast.success(`Moved ${name} to ${foldersById.value.get(folder)?.name ?? (kind === 'skill' ? 'Unfiled' : 'Top level')}`, {
    action: {
      label: 'Open destination',
      onClick: () => { void router.push({ name: 'skills', query: { folder: folder || undefined } }) },
    },
  })
}
async function saveDialog() {
  const current = dialog.value
  if (!current || busy.value) return
  busy.value = true
  dialogError.value = ''
  try {
    if (current.kind === 'move') {
      await credentialClient.moveAgentSkill({ id: current.skill.id, folderId: destination.value })
      moved(current.skill.name, destination.value, 'skill')
    } else {
      const name = folderName.value.trim()
      await credentialClient.saveAgentSkillFolder({ id: current.folder?.id, parentId: destination.value, name })
      if (current.folder && current.folder.parentId !== destination.value) moved(name, destination.value, 'folder')
    }
    if (dialog.value === current) dialog.value = undefined
    void refresh()
  } catch (e) {
    dialogError.value = errorMessage(e)
    void loadFolders()
  } finally { busy.value = false }
}

const { hoveredFolder, startDrag, endDrag, hoverFolder, leaveFolder, dropOnFolder } = useDirectoryDrag<'skill' | 'folder'>({
  enabled: () => ready.value && !unavailable.value && !flat.value && !busy.value,
  canDrop: (item, folder) => (!folder || foldersById.value.has(folder)) && item.parentId !== folder
    && (item.kind === 'skill' || !isWithin(folder, item.id)),
  isExpanded: () => false,
  expand: () => {},
  move: async (item, folder) => {
    busy.value = true
    try {
      if (item.kind === 'skill') await credentialClient.moveAgentSkill({ id: item.id, folderId: folder })
      else await credentialClient.saveAgentSkillFolder({ id: item.id, parentId: folder, keepName: true })
      moved(item.name, folder, item.kind)
      void refresh()
    } catch (e) { notifyError(`Could not move ${item.name}`, { error: e }) }
    finally { busy.value = false }
  },
})

async function removeFolder(folder: AgentSkillFolder) {
  if (!await confirm({ title: 'Delete folder', message: `Delete the empty folder “${folder.name}”?`, confirmLabel: 'Delete', destructive: true })) return
  try {
    await credentialClient.deleteAgentSkillFolder({ id: folder.id })
    if (folderId.value === folder.id) await setQuery(folderQuery(folder.parentId), true)
    folders.value = folders.value.filter(f => f.id !== folder.id)
    void refresh()
  } catch (e) { notifyError('Could not delete the folder', { error: e }) }
}
function folderActions(folder: AgentSkillFolder): RowAction[] {
  return [
    { label: 'New skill', icon: Plus, run: async () => { await router.push(editor('new', 0, folder.id)) } },
    { label: 'New subfolder', icon: FolderPlus, run: () => openDialog({ kind: 'folder' }, folder.id) },
    { label: 'Edit folder', icon: Pencil, run: () => openDialog({ kind: 'folder', folder }, folder.parentId) },
    {
      label: 'Delete folder', icon: Trash2, run: () => removeFolder(folder), destructive: true,
      disabled: folder.hasContents,
      description: folder.hasContents ? 'Move skills and subfolders out first. Archived skills also count.' : undefined,
    },
  ]
}
function skillActions(skill: AgentSkillSummary): RowAction[] {
  return [
    { label: 'Move to folder', icon: FolderInput, disabled: busy.value || !ready.value, run: () => openDialog({ kind: 'move', skill }, skill.folderId) },
    { label: archived.value ? 'Restore' : 'Archive', icon: archived.value ? ArchiveRestore : Archive, disabled: busy.value, run: () => change(skill.name) },
  ]
}
</script>

<template>
  <AiDirectory
    ref="directory"
    v-model="search"
    title="Skills"
    placeholder="Search skills and folders"
    search-label="Search skills"
    :columns="['Revision', 'Flows', 'Updated']"
    :pending="pending || (!ready && !folderError)"
    :error="error || folderError"
    :empty="!unavailable && !rows.length && (filtering || !children.length)"
    :filtered="filtering"
    :empty-message="emptyMessage"
    @clear="clear"
    @retry="refresh"
  >
    <template #action>
      <div class="flex flex-wrap items-center gap-2">
        <SegmentedControl
          v-model="view"
          :options="viewOptions"
          aria-label="Skill list view"
        />
        <Button
          variant="outline"
          :disabled="!ready || unavailable"
          @click="openDialog({ kind: 'folder' }, folderId)"
        >
          <FolderPlus /> New folder
        </Button>
        <Button
          variant="outline"
          :disabled="!ready || unavailable"
          @click="router.push(editor('new', 0, undefined, true))"
        >
          <Upload /> Upload skill
        </Button>
        <Button
          v-if="!unavailable"
          as-child
        >
          <RouterLink :to="editor('new')">
            <Plus /> New skill
          </RouterLink>
        </Button>
      </div>
    </template>
    <template #filters>
      <div class="flex flex-wrap items-center gap-4">
        <label
          v-if="folderId && filtering"
          class="flex items-center gap-2 text-sm"
        >
          <input
            type="checkbox"
            class="size-4 accent-primary focus-visible:ring-2"
            :checked="includeSubfolders"
            @change="setQuery({ subfolders: includeSubfolders ? 'no' : undefined }, true)"
          > Include subfolders
        </label>
        <label class="flex items-center gap-2 text-sm">
          <input
            v-model="archived"
            type="checkbox"
            class="size-4 accent-primary focus-visible:ring-2"
          > Archived
        </label>
      </div>
    </template>
    <template #location>
      <div
        v-if="unavailable"
        class="mb-3 flex items-center gap-3 rounded-md border p-4 text-sm"
        role="alert"
      >
        Folder unavailable
        <Button
          size="sm"
          variant="outline"
          @click="setQuery(folderQuery(''), true)"
        >
          Go to Skills
        </Button>
      </div>
      <div
        v-else-if="!flat && ready"
        class="mb-1 flex min-h-10 min-w-0 items-center border-b pb-1 text-sm"
      >
        <FolderTrail
          label="Skill folders"
          :ancestors="ancestors"
          :current="locationName"
          :href="folderHref"
          :hovered="hoveredFolder"
          @follow="id => setQuery(folderQuery(id))"
          @hover="(event, id) => hoverFolder(event, id, false)"
          @leave="leaveFolder"
          @drop="dropOnFolder"
        >
          <FlowRowMenu
            v-if="currentFolder"
            toolbar
            :label="`Actions for folder ${currentFolder.name}`"
            :actions="folderActions(currentFolder)"
          />
        </FolderTrail>
        <span
          aria-live="polite"
          class="sr-only"
        >{{ locationName }}</span>
      </div>
    </template>
    <FolderRow
      v-for="folder in children"
      :key="`folder:${folder.id}`"
      :folder="folder"
      :href="folderHref(folder.id)"
      :colspan="4"
      :drop-active="hoveredFolder === folder.id"
      draggable
      :drag-enabled="!busy"
      class="max-md:grid max-md:grid-cols-[minmax(0,1fr)_auto]"
      @follow="setQuery(folderQuery(folder.id))"
      @dragstart="startDrag($event, { kind: 'folder', id: folder.id, name: folder.name, parentId: folder.parentId })"
      @dragend="endDrag"
      @dragover="hoverFolder($event, folder.id, false)"
      @dragleave="leaveFolder($event, folder.id)"
      @drop="dropOnFolder($event, folder.id)"
    >
      <template #actions>
        <FlowRowMenu
          toolbar
          :label="`Actions for folder ${folder.name}`"
          :actions="folderActions(folder)"
        />
      </template>
    </FolderRow>
    <TableRow
      v-for="(s, index) in rows"
      :key="s.id"
      class="max-md:grid max-md:grid-cols-[minmax(0,1fr)_auto] max-md:py-2"
    >
      <TableCell class="whitespace-normal">
        <div class="flex items-start gap-2">
          <FlowDragHandle
            v-if="!flat"
            class="-my-0.5"
            :label="`Drag skill ${s.name}`"
            :enabled="!busy"
            @dragstart="startDrag($event, { kind: 'skill', id: s.id, name: s.name, parentId: s.folderId })"
            @dragend="endDrag"
          />
          <div class="min-w-0">
            <RouterLink
              :to="editor(s.id, index)"
              :data-resource-id="s.id"
              class="inline-flex items-center gap-1.5 rounded-sm font-medium wrap-anywhere text-primary-text hover:underline focus-visible:outline-2 focus-visible:outline-ring"
            >
              <FileText
                aria-hidden="true"
                class="size-4 shrink-0 text-muted-foreground"
              />
              {{ s.name }}
            </RouterLink>
            <p class="ms-5.5 max-w-lg text-xs wrap-anywhere text-muted-foreground">
              {{ s.description }}
            </p>
            <p
              v-if="flat || filtering"
              class="ms-5.5 max-w-lg text-xs wrap-anywhere text-muted-foreground"
            >
              {{ folderPath(s.folderPath) || 'Unfiled' }}
            </p>
          </div>
        </div>
      </TableCell>
      <TableCell class="whitespace-normal max-md:col-start-1 max-md:py-0.5 max-md:ps-7.5">
        <span class="text-muted-foreground md:hidden">Revision: </span>
        {{ s.latest ? `v${s.latest}` : 'Draft' }}
        <span
          v-if="s.latest && s.changed"
          class="text-xs text-muted-foreground md:block"
        >Unpublished changes</span>
      </TableCell>
      <TableCell class="max-md:col-start-1 max-md:py-0.5 max-md:ps-7.5">
        {{ s.flows }} {{ s.flows === 1 ? 'flow' : 'flows' }}
      </TableCell>
      <TableCell class="text-muted-foreground max-md:col-start-1 max-md:py-0.5 max-md:ps-7.5">
        <span class="md:hidden">Updated: </span>
        <time :datetime="s.updatedAt">{{ formatTime(s.updatedAt) }}</time>
      </TableCell>
      <TableCell class="max-md:col-start-2 max-md:row-start-1">
        <FlowRowMenu
          toolbar
          :label="`Actions for skill ${s.name}`"
          :actions="skillActions(s)"
        />
      </TableCell>
    </TableRow>
    <template #footer>
      <Button
        v-if="nextOffset && !unavailable"
        class="mt-3"
        variant="outline"
        :disabled="pending"
        @click="load(nextOffset)"
      >
        Load more
      </Button>
      <FlowFolderDialog
        v-model:name="folderName"
        v-model:parent="destination"
        :open="dialog?.kind === 'folder'"
        :folders="dialogFolders"
        :editing="dialog?.kind === 'folder' && !!dialog.folder"
        :busy="busy"
        :error="dialogError"
        @update:open="open => { if (!open) dialog = undefined }"
        @save="saveDialog"
      />
      <Dialog
        :open="dialog?.kind === 'move'"
        @update:open="open => { if (!open && !busy) dialog = undefined }"
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Move to folder</DialogTitle>
            <DialogDescription v-if="dialog?.kind === 'move'">
              Choose a folder for {{ dialog.skill.name }}.
            </DialogDescription>
          </DialogHeader>
          <form
            class="flex flex-col gap-4"
            @submit.prevent="saveDialog"
          >
            <FolderPicker
              v-model="destination"
              :folders="folders"
              :disabled="busy"
              aria-label="Folder"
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
                @click="dialog = undefined"
              >
                Cancel
              </Button>
              <Button
                type="submit"
                :disabled="busy"
              >
                Move
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </template>
  </AiDirectory>
</template>
