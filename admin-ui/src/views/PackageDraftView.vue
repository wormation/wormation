<script setup lang="ts">
import { clone, create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { FolderInput, FolderPlus, GitBranch, Layers, Pencil, Play, Plus, Save, Trash2 } from '@lucide/vue'
import { computed, nextTick, ref, useTemplateRef, watch } from 'vue'
import { onBeforeRouteLeave, useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { errorMessage, flowClient, loadFlowIconChoices, packageClient } from '@/api/client'
import IconPicker from '@/components/IconPicker.vue'
import PackageBindingsForm from '@/components/PackageBindingsForm.vue'
import PackageUpdateReview from '@/components/PackageUpdateReview.vue'
import PackageEntryDialog from '@/components/PackageEntryDialog.vue'
import PackageEnvironmentVariables from '@/components/PackageEnvironmentVariables.vue'
import PackageTile from '@/components/PackageTile.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import { Textarea } from '@/components/ui/textarea'
import { useConfirm } from '@/composables/useConfirm'
import { packageEditQuery } from '@/composables/usePackageDraftNavigation'
import FlowDirectoryFolderRow from '@/flow/FlowDirectoryFolderRow.vue'
import FlowDragHandle from '@/flow/FlowDragHandle.vue'
import FlowFolderDialog from '@/flow/FlowFolderDialog.vue'
import FlowIcon from '@/flow/FlowIcon.vue'
import FlowRowMenu, { type RowAction } from '@/flow/FlowRowMenu.vue'
import FolderPicker from '@/flow/FolderPicker.vue'
import { directoryIndent, groupBy } from '@/flow/directory'
import { useDirectoryDrag, type DirectoryItem } from '@/flow/useDirectoryDrag'
import type { Flow } from '@/gen/wormation/v1/flow_pb'
import {
  PackageDraftManifestSchema,
  PackageFolderPathSchema,
  PackageBindingsSchema,
  PackageReleaseKeySchema,
  type PackageDraft,
  type PackageDraftEntry,
  type PackageDraftManifest,
  type PackageMember,
  type ReviewPackageResponse,
} from '@/gen/wormation/v1/flow_package_pb'
import { formatPackageVersion, packageContentsLabel } from '@/lib/packageVersion'
import { useAuthStore } from '@/stores/auth'

const props = defineProps<{ name: string }>()
const route = useRoute()
const router = useRouter()
const confirm = useConfirm()
const auth = useAuthStore()
const discardIssue = ref<'changed' | 'missing' | 'uncertain'>()
const state = ref<PackageDraft>()
const manifest = ref<PackageDraftManifest>()
const saved = ref('')
const error = ref('')
const busy = ref(false)
const pending = ref(true)
const copyOpen = ref(false)
const iconOpen = ref(false)
const pendingIcon = ref<string>()
const copyIds = ref<string[]>([])
const choices = ref<Flow[]>([])
const folderName = ref('')
const folderParent = ref('')
const editFolder = ref('')
const folderOpen = ref(false)
const folderError = ref('')
const collapsedFolders = ref(new Set<string>())
const moveFlow = ref<PackageMember>()
const moveDestination = ref('')
const moveError = ref('')
const releaseSection = useTemplateRef<HTMLElement>('releaseSection')
const releaseError = ref('')
const reviewed = ref<ReviewPackageResponse>()
const entryDialog = ref<{ key?: string }>()
const testEntry = ref('')
const items = ref('[{}]')
const bindings = ref(create(PackageBindingsSchema, { environment: 'default' }))
const testBindings = ref(create(PackageBindingsSchema, { environment: 'default' }))
const editQuery = computed(() => packageEditQuery(route.query))
const preparing = computed(() => editQuery.value.newRelease === '1')
const updateTarget = computed(() => {
  if (preparing.value) return undefined
  const { version, digest } = editQuery.value
  const base = reviewed.value
  if (typeof version === 'string' && typeof digest === 'string') {
    return create(PackageReleaseKeySchema, { packageName: props.name, version, digest })
  }
  if (base?.baseVersion && base.baseDigest) {
    return create(PackageReleaseKeySchema, { packageName: props.name, version: base.baseVersion, digest: base.baseDigest })
  }
  return undefined
})

const dirty = computed(() => !!manifest.value && JSON.stringify(manifest.value) !== saved.value)
const members = computed(() => state.value?.members ?? [])
const entryKeys = computed(() => Object.keys(manifest.value?.entries ?? {}).sort())
const entryRows = computed(() => {
  const entries = manifest.value?.entries ?? {}
  return entryKeys.value.flatMap((key) => {
    const entry = entries[key]
    return entry ? [{ key, entry, member: members.value.find((member) => member.key === entry.memberKey) }] : []
  })
})
const folders = computed(() => (manifest.value?.folders ?? []).map(({ segments }) => segments).sort((a, b) => {
  for (let index = 0; index < Math.min(a.length, b.length); index += 1) {
    const compared = (a[index] ?? '').localeCompare(b[index] ?? '')
    if (compared) return compared
  }
  return a.length - b.length
}))
const root = JSON.stringify([])
const folderValue = (path: readonly string[]) => JSON.stringify(path)
const folderPaths = computed(() => new Map([[], ...folders.value].map((path) => [folderValue(path), path])))
const folderChoices = computed(() => folders.value.map((path) => ({ id: folderValue(path), path })))
const dialogFolders = computed(() => {
  const current = folderPaths.value.get(editFolder.value)
  return folderChoices.value.filter(({ path }) => !current?.length || !startsWith(path, current))
})
const directoryLocked = computed(() => busy.value || dirty.value)
const { draggedItem, hoveredFolder, startDrag, endDrag, hoverFolder, leaveFolder, dropOnFolder } = useDirectoryDrag({
  enabled: () => !directoryLocked.value && !pending.value && !folderOpen.value && !moveFlow.value,
  canDrop,
  isExpanded: (id) => !collapsedFolders.value.has(id),
  expand: (id) => collapsedFolders.value.delete(id),
  move: moveDroppedItem,
})

type FolderRow = { kind: 'folder'; id: string; path: string[]; name: string; parentId: string; depth: number; hasContents: boolean }
type MemberRow = { kind: 'flow'; id: string; member: PackageMember; parentId: string; depth: number }
const rows = computed(() => {
  const folderChildren = groupBy(folderChoices.value, ({ path }) => folderValue(path.slice(0, -1)))
  const flowChildren = groupBy(members.value, ({ key }) => memberFolder(key))
  const entries: (FolderRow | MemberRow)[] = []

  function appendFlows(parentId: string, depth: number) {
    for (const member of flowChildren.get(parentId) ?? []) {
      entries.push({ kind: 'flow', id: member.key, member, parentId, depth })
    }
  }
  function appendFolders(parentId: string, depth: number) {
    for (const { id, path } of folderChildren.get(parentId) ?? []) {
      entries.push({
        kind: 'folder', id, path, parentId, depth, name: path.at(-1) ?? '',
        hasContents: folderChildren.has(id) || flowChildren.has(id),
      })
      if (collapsedFolders.value.has(id)) continue
      appendFolders(id, depth + 1)
      appendFlows(id, depth + 1)
    }
  }
  appendFolders(root, 0)
  entries.push({ kind: 'folder', id: root, path: [], name: 'Package root', parentId: root, depth: 0, hasContents: flowChildren.has(root) })
  if (!collapsedFolders.value.has(root)) appendFlows(root, 1)
  return entries
})
const testMember = computed(() => members.value.find((member) => member.id === route.query.test))
const memberEntries = computed(() => {
  const member = testMember.value
  if (!member) return []
  return entryKeys.value.filter((key) => manifest.value?.entries[key]?.memberKey === member.key)
})
const reviewedVersion = computed(() => reviewed.value?.preview?.summary?.release?.version)
const ready = computed(() => !dirty.value && !!reviewedVersion.value && !!reviewed.value?.preview
  && (bindings.value.credentials?.length ?? 0) === reviewed.value.preview.credentials.length)

function apply(draft: PackageDraft | undefined) {
  if (!draft?.manifest) throw new Error('Package draft is unavailable.')
  state.value = draft
  discardIssue.value = undefined
  manifest.value = clone(PackageDraftManifestSchema, draft.manifest)
  saved.value = JSON.stringify(manifest.value)
  reviewed.value = undefined
  releaseError.value = ''
}

async function action(work: () => Promise<void>, errorTarget = error) {
  if (busy.value) return
  busy.value = true
  errorTarget.value = ''
  try {
    await work()
  } catch (failure) {
    errorTarget.value = errorMessage(failure)
  } finally {
    busy.value = false
  }
}

watch(() => props.name, async (name, _, invalidate) => {
  const controller = new AbortController()
  invalidate(() => controller.abort())
  pending.value = true
  error.value = ''
  state.value = undefined
  discardIssue.value = undefined
  reviewed.value = undefined
  manifest.value = undefined
  collapsedFolders.value.clear()
  folderOpen.value = false
  iconOpen.value = false
  moveFlow.value = undefined
  entryDialog.value = undefined
  try {
    const result = await packageClient.getPackageDraft({ packageName: name }, { signal: controller.signal })
    if (!controller.signal.aborted) apply(result.draft)
  } catch (failure) {
    if (!controller.signal.aborted) {
      if (ConnectError.from(failure).code === Code.NotFound) discardIssue.value = 'missing'
      else error.value = errorMessage(failure)
    }
  } finally {
    if (!controller.signal.aborted) pending.value = false
  }
}, { immediate: true })

watch([() => route.query.test, pending], async ([member, loading]) => {
  if (!member || loading) return
  await nextTick()
  showReleaseOptions()
})
function confirmLeave() {
  return !dirty.value || window.confirm('Discard unsaved package changes?')
}
onBeforeRouteLeave(confirmLeave)
auth.registerTenantLeave(() => dirty.value, confirmLeave)

function discard() {
  const draft = state.value
  if (!draft?.discardToken || !auth.editor || discardIssue.value) return
  void action(async () => {
    const counts = packageContentsLabel(draft.members.length, Object.keys(draft.manifest?.entries ?? {}).length)
    if (!await confirm({
      title: 'Discard shared draft?',
      message: `All editors in this tenant will lose the saved draft of ${draft.packageName} (${counts}) and its member flows. You will also lose your unsaved changes. This cannot be undone. Installed releases and deployments stay available.`,
      cancelLabel: 'Keep draft', confirmLabel: 'Discard draft', destructive: true,
    }) || state.value !== draft) return
    let installed: boolean
    try {
      const result = await packageClient.discardPackageDraft({
        packageName: draft.packageName, discardToken: draft.discardToken,
      })
      installed = result.hasInstalledRelease
    } catch (failure) {
      if (state.value !== draft) return
      const code = ConnectError.from(failure).code
      discardIssue.value = code === Code.NotFound ? 'missing' : code === Code.FailedPrecondition ? 'changed' : 'uncertain'
      if (discardIssue.value === 'uncertain') error.value = errorMessage(failure)
      return
    }
    if (state.value !== draft) return
    state.value = undefined
    manifest.value = undefined
    reviewed.value = undefined
    toast.success(`Discarded the shared draft of ${draft.packageName}`)
    await router.replace({
      name: 'library',
      query: { hideUnused: route.query.hideUnused, ...(installed ? { package: draft.packageName } : { view: 'drafts' }) },
    })
  })
}

function reloadDraft() {
  const current = state.value
  void action(async () => {
    if (dirty.value && !await confirm({
      title: 'Reload shared draft?', message: 'Reloading replaces your unsaved changes with the latest saved draft.',
      confirmLabel: 'Reload draft', cancelLabel: 'Keep editing',
    })) return
    try {
      const result = await packageClient.getPackageDraft({ packageName: props.name })
      if (state.value === current) apply(result.draft)
    } catch (failure) {
      if (ConnectError.from(failure).code !== Code.NotFound) throw failure
      discardIssue.value = 'missing'
    }
  })
}

function openIcon() {
  pendingIcon.value = manifest.value?.icon
  iconOpen.value = true
}

function chooseIcon() {
  if (manifest.value) manifest.value.icon = pendingIcon.value
  iconOpen.value = false
}

function save() {
  if (!manifest.value) return
  const body = manifest.value
  void action(async () => {
    if (await writeManifest(body)) toast.success('Package draft saved')
  })
}

async function writeManifest(body: PackageDraftManifest) {
  const current = state.value
  if (!current) return false
  const result = await packageClient.savePackageDraft({
    packageName: props.name, expectedRevision: current.revision, manifest: body,
  })
  if (state.value !== current) return false
  apply(result.draft)
  return true
}

function addMembers(ids: string[], path: readonly string[] = []) {
  const draft = state.value
  if (!draft || dirty.value) return
  void action(async () => {
    const result = await packageClient.addPackageMembers({
      packageName: props.name,
      expectedRevision: draft.revision,
      memberTitle: ids.length ? '' : 'Untitled flow',
      copyFlowIds: ids,
      folder: path.length ? { segments: [...path] } : undefined,
    })
    apply(result.draft)
    if (ids.length) {
      copyIds.value = []
      copyOpen.value = false
    } else {
      const created = result.draft?.members.find((member) => !draft.members.some(({ id }) => id === member.id))
      if (created) await router.push({ name: 'flow', params: { id: created.id }, query: editQuery.value })
    }
  })
}

function removeMember(key: string) {
  const draft = state.value
  if (!draft) return
  void action(async () => {
    const result = await packageClient.removePackageMember({ packageName: props.name, expectedRevision: draft.revision, memberKey: key })
    apply(result.draft)
  })
}

function openCopy() {
  copyOpen.value = !copyOpen.value
  if (copyOpen.value) void action(async () => { choices.value = (await flowClient.listFlows({})).flows })
}

function startsWith(path: readonly string[], prefix: readonly string[]) {
  return prefix.every((segment, index) => path[index] === segment)
}

function memberFolder(key: string) {
  return folderValue(manifest.value?.placement[key]?.segments ?? [])
}

function relocateFolder(draft: PackageDraftManifest, from: readonly string[], to: readonly string[]) {
  for (const { segments } of [...draft.folders, ...Object.values(draft.placement)]) {
    if (startsWith(segments, from)) segments.splice(0, from.length, ...to)
  }
}

function revealFolder(path: readonly string[]) {
  for (let depth = 1; depth <= path.length; depth += 1) {
    collapsedFolders.value.delete(folderValue(path.slice(0, depth)))
  }
  if (!path.length) collapsedFolders.value.delete(root)
}

function toggleFolder(id: string) {
  if (!collapsedFolders.value.delete(id)) collapsedFolders.value.add(id)
}

async function saveFolder() {
  if (!manifest.value || !folderName.value.trim() || directoryLocked.value) return
  const parent = folderPaths.value.get(folderParent.value) ?? []
  const current = folderPaths.value.get(editFolder.value)
  const folder = [...parent, folderName.value.trim()]
  if (current?.length && startsWith(parent, current)) {
    folderError.value = 'Choose a destination outside the folder you are moving.'
    return
  }
  if (folderPaths.value.has(folderValue(folder)) && folderValue(folder) !== editFolder.value) {
    folderError.value = 'A folder with that name already exists here.'
    return
  }
  const draft = clone(PackageDraftManifestSchema, manifest.value)
  if (current?.length) {
    relocateFolder(draft, current, folder)
  } else {
    draft.folders.push(create(PackageFolderPathSchema, { segments: folder }))
  }
  busy.value = true
  folderError.value = ''
  try {
    if (await writeManifest(draft)) {
      revealFolder(parent)
      folderOpen.value = false
    }
  } catch (failure) {
    folderError.value = errorMessage(failure)
  } finally {
    busy.value = false
  }
}

function openFolder(parent: readonly string[] = [], path?: readonly string[]) {
  if (busy.value || dirty.value) return
  editFolder.value = path ? folderValue(path) : ''
  folderParent.value = parent.length ? folderValue(parent) : ''
  folderName.value = path?.at(-1) ?? ''
  folderError.value = ''
  folderOpen.value = true
}

function folderActions({ path, hasContents }: FolderRow): RowAction[] {
  const disabled = directoryLocked.value
  const actions: RowAction[] = [
    { label: 'New flow', icon: Plus, run: () => addMembers([], path), disabled },
    { label: 'New subfolder', icon: FolderPlus, run: () => openFolder(path), disabled },
    { label: 'Edit folder', icon: Pencil, run: () => openFolder(path.slice(0, -1), path), disabled },
  ]
  if (!hasContents) {
    actions.push({ label: 'Delete folder', icon: Trash2, run: () => deleteFolder(path), destructive: true, disabled })
  }
  return actions
}

function memberActions(member: PackageMember): RowAction[] {
  return [
    { label: 'Move to folder', icon: FolderInput, run: () => openMove(member), disabled: directoryLocked.value || !folderChoices.value.length },
    { label: 'Remove flow', icon: Trash2, run: () => removeMember(member.key), destructive: true, disabled: directoryLocked.value },
  ]
}

async function deleteFolder(path: readonly string[]) {
  const current = state.value
  const name = path.at(-1)
  if (!await confirm({ title: 'Delete folder?', message: `Delete the empty folder “${name}”?`, confirmLabel: 'Delete', destructive: true })) return
  if (state.value !== current || !manifest.value || directoryLocked.value) return
  const draft = clone(PackageDraftManifestSchema, manifest.value)
  const id = folderValue(path)
  draft.folders = draft.folders.filter(({ segments }) => folderValue(segments) !== id)
  void action(async () => {
    if (await writeManifest(draft)) collapsedFolders.value.delete(id)
  })
}

function canDrop(item: DirectoryItem, folderId: string) {
  const destination = folderPaths.value.get(folderId)
  if (!destination || item.parentId === folderId) return false
  if (item.kind === 'flow') return true
  const source = folderPaths.value.get(item.id)
  return !!source?.length && !startsWith(destination, source)
    && !folderPaths.value.has(folderValue([...destination, item.name]))
}

function folderHint(row: FolderRow) {
  if (row.id !== root) return row.hasContents ? undefined : 'Empty folder'
  if (draggedItem.value && canDrop(draggedItem.value, root)) return 'Drop here to move to package root'
}

async function moveItem(item: DirectoryItem, folderId: string) {
  const destination = folderPaths.value.get(folderId)
  if (!manifest.value || !destination) return false
  const draft = clone(PackageDraftManifestSchema, manifest.value)
  if (item.kind === 'folder') {
    const source = folderPaths.value.get(item.id)
    if (!source?.length) return false
    relocateFolder(draft, source, [...destination, item.name])
  } else if (destination.length) {
    draft.placement[item.id] = create(PackageFolderPathSchema, { segments: [...destination] })
  } else {
    delete draft.placement[item.id]
  }
  if (!await writeManifest(draft)) return false
  revealFolder(destination)
  toast.success(`Moved ${item.name} to ${destination.at(-1) ?? 'Package root'}`)
  return true
}

function moveDroppedItem(item: DirectoryItem, folderId: string) {
  return action(async () => { await moveItem(item, folderId) })
}

function openMove(member: PackageMember) {
  moveDestination.value = memberFolder(member.key)
  if (moveDestination.value === root) moveDestination.value = ''
  moveError.value = ''
  moveFlow.value = member
}

async function saveMove() {
  const member = moveFlow.value
  if (!member || directoryLocked.value) return
  const item: DirectoryItem = { kind: 'flow', id: member.key, name: member.name, parentId: memberFolder(member.key) }
  const destination = moveDestination.value || root
  if (!canDrop(item, destination)) return
  busy.value = true
  moveError.value = ''
  try {
    if (await moveItem(item, destination)) moveFlow.value = undefined
  } catch (failure) {
    moveError.value = errorMessage(failure)
  } finally {
    busy.value = false
  }
}

function entryActions(key: string): RowAction[] {
  return [
    { label: 'Edit entry point', icon: Pencil, run: () => { entryDialog.value = { key } }, disabled: busy.value },
    { label: 'Remove entry point', icon: Trash2, run: () => removeEntry(key), disabled: busy.value, destructive: true },
  ]
}

function saveEntry(key: string, entry: PackageDraftEntry) {
  if (busy.value || !manifest.value) return
  manifest.value.entries[key] = entry
  entryDialog.value = undefined
}

async function removeEntry(key: string) {
  const current = manifest.value
  if (!current || busy.value) return
  if (!await confirm({
    title: 'Remove entry point?',
    message: `Remove “${key}” from this draft? Published releases keep their existing entry points.`,
    confirmLabel: 'Remove entry point',
    destructive: true,
  })) return
  if (manifest.value === current && !busy.value) delete current.entries[key]
}

function restoreEntryFocus(event: Event) {
  event.preventDefault()
  document.getElementById('package-entry-add')?.focus()
}

function showReleaseOptions() {
  releaseSection.value?.focus({ preventScroll: true })
  releaseSection.value?.scrollIntoView({ block: 'start' })
}

function review() {
  const current = state.value
  if (!current || dirty.value) return
  void action(async () => {
    const previous = reviewed.value
    const result = await packageClient.reviewPackage({ packageName: props.name }).catch((failure: unknown) => {
      reviewed.value = undefined
      throw failure
    })
    if (state.value !== current) return
    reviewed.value = result
    testEntry.value = memberEntries.value[0] ?? result.preview?.summary?.entries[0]?.key ?? ''
    if (!previous || previous.revision !== result.revision || previous.baseDigest !== result.baseDigest ||
        previous.baseDeployment !== result.baseDeployment) {
      bindings.value = result.suggested ?? create(PackageBindingsSchema, { environment: 'default' })
      testBindings.value = result.testBindings ?? create(PackageBindingsSchema, { environment: 'default' })
    }
  }, releaseError)
}

function complete(test: boolean) {
  const review = reviewed.value
  if (!review || dirty.value || (!test && !ready.value)) return
  void action(async () => {
    const release = { packageName: props.name, revision: review.revision, bindings: test ? testBindings.value : bindings.value }
    try {
      if (test) {
        const { flowId, runId } = await packageClient.testPackageDraft({ reviewedDraft: release, entryKey: testEntry.value, itemsJson: items.value })
        await router.push({ name: 'flow', params: { id: flowId }, query: { ...editQuery.value, run: runId } })
      } else {
        const { summary } = await packageClient.publishPackage(release)
        const label = formatPackageVersion(summary?.release?.version ?? reviewedVersion.value)
        toast.success(`Published ${release.packageName}@${label}`)
        await router.push({ name: 'library', query: { package: release.packageName, hideUnused: route.query.hideUnused } })
      }
    } catch (failure) {
      if (ConnectError.from(failure).code === Code.FailedPrecondition) reviewed.value = undefined
      throw failure
    }
  }, releaseError)
}
</script>

<template>
  <main class="space-y-6 p-5">
    <header class="space-y-2 border-b pb-4">
      <RouterLink
        :to="{ name: 'library', query: { hideUnused: route.query.hideUnused } }"
        class="text-sm text-primary-text hover:underline"
      >Library</RouterLink>
      <div class="flex flex-wrap items-end justify-between gap-3">
        <div class="flex min-w-0 items-center gap-3 [overflow-wrap:anywhere]">
          <button
            v-if="manifest"
            type="button"
            aria-label="Change package icon"
            title="Change package icon"
            :disabled="busy"
            class="group relative shrink-0 rounded-lg focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
            @click="openIcon"
          >
            <PackageTile
              :package-name="name"
              :icon="manifest.icon"
            />
            <span class="absolute -right-1 -bottom-1 grid size-5 place-items-center rounded-full border bg-background text-muted-foreground group-hover:text-foreground">
              <Pencil
                aria-hidden="true"
                class="size-3"
              />
            </span>
          </button>
          <div class="min-w-0">
            <h1 class="text-2xl font-semibold">
              {{ manifest?.title || name }}
            </h1>
            <p class="text-sm text-muted-foreground">
              {{ name }} · Package draft
              <span v-if="preparing"> · Preparing new release</span>
              <span v-else-if="updateTarget"> · Editing {{ formatPackageVersion(updateTarget.version) }}</span>
            </p>
          </div>
        </div>
        <div class="flex flex-wrap gap-2">
          <Button
            v-if="auth.editor && state?.discardToken"
            variant="ghost"
            :disabled="busy || !!discardIssue"
            @click="discard"
          >
            <Trash2 /> Discard draft
          </Button>
          <Button
            v-if="manifest"
            variant="outline"
            @click="showReleaseOptions"
          >
            Release options
          </Button>
          <Button
            :disabled="!dirty || busy"
            @click="save"
          >
            <Save /> Save package draft
          </Button>
        </div>
      </div>
    </header>

    <div
      v-if="discardIssue"
      class="flex flex-wrap items-center gap-3 rounded-md border p-3 text-sm"
      role="alert"
    >
      <template v-if="discardIssue === 'missing'">
        The shared draft is no longer available.
        <RouterLink
          class="text-primary-text underline"
          :to="{ name: 'library', query: { hideUnused: route.query.hideUnused } }"
        >Return to Library</RouterLink>
      </template>
      <template v-else>
        {{ discardIssue === 'changed' ? 'The shared draft changed.' : 'Could not confirm whether the draft was discarded.' }}
        Reload and check the draft before discarding it.
        <Button
          variant="outline"
          :disabled="busy"
          @click="reloadDraft"
        >
          Reload draft
        </Button>
      </template>
    </div>
    <p
      v-if="error"
      class="rounded-md border border-destructive/30 bg-destructive/5 p-3 text-sm text-destructive"
      role="alert"
    >
      {{ error }}
    </p>
    <p
      v-if="pending"
      class="text-sm text-muted-foreground"
      role="status"
    >
      Loading draft…
    </p>
    <Dialog v-model:open="iconOpen">
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Package icon</DialogTitle>
          <DialogDescription>The Library shows the icon after you save the draft. Exports include it once you publish a new release.</DialogDescription>
        </DialogHeader>
        <form
          class="space-y-4"
          @submit.prevent="chooseIcon"
        >
          <IconPicker
            v-model="pendingIcon"
            label="Icon"
            search-label="Search package icons"
            default-label="Default package icon"
            fallback="package"
            :load-choices="loadFlowIconChoices"
          />
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              @click="iconOpen = false"
            >
              Cancel
            </Button>
            <Button type="submit">
              Use icon
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
    <template v-if="manifest">
      <section
        class="grid gap-3 md:grid-cols-2"
        aria-label="Package details"
      >
        <label class="space-y-1 text-sm"><span>Display title</span><Input
          v-model.trim="manifest.title"
          :disabled="busy"
        /></label>
        <label class="space-y-1 text-sm"><span>Description</span><Input
          v-model="manifest.description"
          :disabled="busy"
        /></label>
        <PackageEnvironmentVariables
          v-model="manifest.variables"
          :disabled="busy"
          class="md:col-span-2"
        />
      </section>

      <div class="grid items-start gap-5 lg:grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)]">
        <section
          class="min-w-0 space-y-4 rounded-md border p-4"
          aria-labelledby="package-flows-heading"
        >
          <div class="flex flex-wrap items-center justify-between gap-3">
            <h2
              id="package-flows-heading"
              class="flex items-center gap-2 font-semibold"
            >
              <Layers class="size-4" /> Member flows
            </h2>
            <div class="flex flex-wrap items-center gap-2">
              <Button
                variant="outline"
                :disabled="busy || dirty"
                @click="openCopy"
              >
                Copy existing flows
              </Button>
              <Button
                variant="outline"
                :disabled="busy || dirty"
                @click="openFolder()"
              >
                <FolderPlus /> New folder
              </Button>
              <Button
                :disabled="busy || dirty"
                @click="addMembers([])"
              >
                <Plus /> New flow
              </Button>
            </div>
          </div>
          <p class="text-sm text-muted-foreground">
            A member runs through a package entry or from another member in the same release.
          </p>
          <p
            v-if="dirty"
            class="text-sm text-muted-foreground"
          >
            Save the package draft before organizing flows and folders.
          </p>
          <Table :aria-busy="busy">
            <TableHeader>
              <TableRow>
                <TableHead>Name</TableHead>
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
                  :name="row.name"
                  :depth="row.depth"
                  :expanded="!collapsedFolders.has(row.id)"
                  :drop-active="hoveredFolder === row.id"
                  :hint="folderHint(row)"
                  @toggle="toggleFolder(row.id)"
                  @dragover="hoverFolder($event, row.id, row.id !== root)"
                  @dragleave="leaveFolder($event, row.id)"
                  @drop="dropOnFolder($event, row.id)"
                >
                  <template #handle>
                    <FlowDragHandle
                      v-if="row.id !== root"
                      :label="`Drag folder ${row.name}`"
                      :enabled="!directoryLocked"
                      @dragstart="startDrag($event, row)"
                      @dragend="endDrag"
                    />
                  </template>
                  <template #actions>
                    <FlowRowMenu
                      v-if="row.id !== root"
                      :label="`Actions for folder ${row.name}`"
                      :actions="folderActions(row)"
                    />
                  </template>
                </FlowDirectoryFolderRow>
                <TableRow v-else>
                  <TableCell :style="{ paddingInlineStart: directoryIndent(row.depth) }">
                    <div class="flex flex-wrap items-center gap-x-2 gap-y-1">
                      <FlowDragHandle
                        :label="`Drag flow ${row.member.name}`"
                        :enabled="!directoryLocked"
                        @dragstart="startDrag($event, { kind: 'flow', id: row.id, name: row.member.name, parentId: row.parentId })"
                        @dragend="endDrag"
                      />
                      <RouterLink
                        :to="{ name: 'flow', params: { id: row.member.id }, query: editQuery }"
                        class="inline-flex min-w-0 items-center gap-1.5 font-medium text-primary-text hover:underline"
                      >
                        <FlowIcon />
                        <span class="min-w-0 wrap-break-word">{{ row.member.name }}</span>
                      </RouterLink>
                    </div>
                  </TableCell>
                  <TableCell class="text-right">
                    <FlowRowMenu
                      :label="`Actions for ${row.member.name}`"
                      :actions="memberActions(row.member)"
                    />
                  </TableCell>
                </TableRow>
              </template>
            </TableBody>
          </Table>
          <FlowFolderDialog
            v-model:open="folderOpen"
            v-model:name="folderName"
            v-model:parent="folderParent"
            :folders="dialogFolders"
            :editing="!!editFolder"
            :busy="busy"
            :error="folderError"
            @save="saveFolder"
          />
          <Dialog
            :open="!!moveFlow"
            @update:open="(open) => { if (!open && !busy) moveFlow = undefined }"
          >
            <DialogContent>
              <DialogHeader>
                <DialogTitle>Move to folder</DialogTitle>
                <DialogDescription>Choose a folder for {{ moveFlow?.name }}.</DialogDescription>
              </DialogHeader>
              <form
                class="space-y-4"
                @submit.prevent="saveMove"
              >
                <FolderPicker
                  v-model="moveDestination"
                  :folders="folderChoices"
                  :disabled="busy"
                  empty-label="Package root"
                  aria-label="Destination folder"
                />
                <p
                  v-if="moveError"
                  role="alert"
                  class="text-sm text-destructive"
                >
                  {{ moveError }}
                </p>
                <DialogFooter>
                  <Button
                    type="button"
                    variant="outline"
                    :disabled="busy"
                    @click="moveFlow = undefined"
                  >
                    Cancel
                  </Button>
                  <Button
                    type="submit"
                    :disabled="directoryLocked || (moveDestination || root) === memberFolder(moveFlow?.key ?? '')"
                  >
                    Save
                  </Button>
                </DialogFooter>
              </form>
            </DialogContent>
          </Dialog>
          <div
            v-if="copyOpen"
            class="space-y-2"
          >
            <select
              v-model="copyIds"
              aria-label="Flows to copy"
              multiple
              class="w-full rounded-md border bg-background p-2 text-sm"
            >
              <option
                v-for="flow in choices"
                :key="flow.id"
                :value="flow.id"
              >
                {{ flow.name }}
              </option>
            </select>
            <Button
              size="sm"
              :disabled="busy || dirty || !copyIds.length"
              @click="addMembers(copyIds)"
            >
              Copy selected flows
            </Button>
          </div>
        </section>

        <section
          class="min-w-0 space-y-4 rounded-md border p-4"
          aria-labelledby="package-entries-heading"
        >
          <div class="flex flex-wrap items-center justify-between gap-3">
            <h2
              id="package-entries-heading"
              class="flex items-center gap-2 font-semibold"
            >
              <GitBranch class="size-4" /> Entry points
            </h2>
            <Button
              id="package-entry-add"
              variant="outline"
              :disabled="busy || !members.length || entryKeys.length >= 16"
              @click="entryDialog = {}"
            >
              <Plus /> New entry point
            </Button>
          </div>
          <p class="text-sm text-muted-foreground">
            Entry points give callers a named way to run a package flow and get a result.
          </p>
          <ul
            v-if="entryRows.length"
            class="divide-y rounded-md border"
          >
            <li
              v-for="row in entryRows"
              :key="row.key"
              class="flex items-start gap-2 p-3"
            >
              <div class="min-w-0 flex-1 space-y-1">
                <div class="flex flex-wrap items-baseline gap-x-2">
                  <span class="break-words text-sm font-medium">{{ row.entry.title }}</span>
                  <code class="break-all text-xs text-muted-foreground">{{ row.key }}</code>
                </div>
                <p
                  v-if="row.entry.description"
                  class="break-words text-xs text-muted-foreground"
                >
                  {{ row.entry.description }}
                </p>
                <p class="break-words text-xs text-muted-foreground">
                  <RouterLink
                    v-if="row.member"
                    :to="{ name: 'flow', params: { id: row.member.id }, query: editQuery }"
                    class="text-primary-text hover:underline"
                  >{{ row.member.name }}</RouterLink>
                  <span v-else>Missing member flow</span>
                  · Returns <code>{{ row.entry.resultNode }} / {{ row.entry.resultPort }}</code>
                </p>
              </div>
              <FlowRowMenu
                :label="`Actions for entry point ${row.key}`"
                :actions="entryActions(row.key)"
              />
            </li>
          </ul>
          <p
            v-else
            class="rounded-md border border-dashed p-3 text-sm text-muted-foreground"
          >
            {{ members.length ? 'No entry points yet. Add one to make a member flow callable.' : 'Add a member flow before creating an entry point.' }}
          </p>
          <PackageEntryDialog
            v-if="entryDialog"
            :entries="manifest.entries"
            :members="members"
            :original-key="entryDialog.key"
            :preferred-member="testMember?.key"
            @close="entryDialog = undefined"
            @save="saveEntry"
            @close-auto-focus="restoreEntryFocus"
          />
        </section>
      </div>

      <section
        ref="releaseSection"
        class="space-y-4 rounded-md border p-4"
        aria-label="Review and publish"
        tabindex="-1"
      >
        <div class="space-y-1">
          <h2 class="font-semibold">
            Release package
          </h2>
          <p class="text-sm text-muted-foreground">
            {{ preparing ? 'Review the saved draft to publish a new version.' : 'Review the saved draft to update a deployment or publish a new version.' }}
            Saving and testing leave existing callers unchanged.
          </p>
        </div>
        <p
          v-if="testMember"
          class="text-sm text-muted-foreground"
        >
          <template v-if="memberEntries.length">
            To test {{ testMember.name }}, review the draft, then choose Test draft entry.
          </template>
          <template v-else>
            {{ testMember.name }} has no entry point. Add one above, or test an entry that calls it.
          </template>
        </p>
        <div class="flex flex-wrap items-center gap-3">
          <Button
            variant="outline"
            :disabled="busy || dirty"
            @click="review"
          >
            {{ reviewed ? 'Review again' : 'Review release' }}
          </Button>
          <p
            v-if="dirty"
            class="text-sm text-muted-foreground"
          >
            Save the package draft before reviewing it.
          </p>
        </div>
        <p
          v-if="releaseError"
          class="text-sm text-destructive"
          role="alert"
        >
          {{ releaseError }}
        </p>
        <template v-if="reviewed?.preview && !dirty">
          <PackageUpdateReview
            v-if="updateTarget"
            :key="updateTarget.digest"
            :release="updateTarget"
            :draft="reviewed"
            @applied="router.push({ name: 'library', query: { package: name, version: updateTarget?.version, hideUnused: route.query.hideUnused } })"
          />
          <h3 class="border-t pt-4 font-semibold">
            New release · {{ formatPackageVersion(reviewedVersion) }}
          </h3>
          <ul
            v-if="reviewed.entryChanges.length"
            class="list-disc space-y-1 pl-5 text-sm"
          >
            <li
              v-for="change in reviewed.entryChanges"
              :key="change"
            >
              {{ change }}
            </li>
          </ul>
          <PackageBindingsForm
            v-model="bindings"
            :preview="reviewed.preview"
            :sources="reviewed.testBindings"
          />
          <Button
            :disabled="busy || !ready || !!reviewed.preview.problems.length"
            @click="complete(false)"
          >
            Publish {{ formatPackageVersion(reviewedVersion) }}
          </Button>
          <h3 class="border-t pt-4 font-semibold">
            Draft test
          </h3>
          <PackageBindingsForm
            v-model="testBindings"
            :preview="reviewed.preview"
            :sources="reviewed.testBindings"
            bindings-only
          />
          <div class="grid gap-3 border-t pt-3 sm:grid-cols-[12rem_minmax(0,1fr)_auto] sm:items-end">
            <div class="space-y-1 text-sm">
              <label for="package-test-entry">Draft test entry</label>
              <SimpleSelect
                id="package-test-entry"
                v-model="testEntry"
                :options="entryKeys.map((key) => ({ value: key, label: key }))"
              />
            </div>
            <label class="space-y-1 text-sm"><span>Test input items (JSON)</span><Textarea
              v-model="items"
              rows="2"
              class="font-mono text-xs"
            /></label>
            <Button
              variant="outline"
              :disabled="busy || testBindings.credentials.length !== reviewed.preview.credentials.length || !testEntry"
              @click="complete(true)"
            >
              <Play /> Test draft entry
            </Button>
          </div>
        </template>
      </section>
    </template>
  </main>
</template>
