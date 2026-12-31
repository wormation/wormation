<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { ChevronRight, FilePenLine, Package, Plus, Search, Upload, X } from '@lucide/vue'
import { computed, nextTick, onScopeDispose, ref, useTemplateRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { errorMessage, packageClient } from '@/api/client'
import SkillImport from '@/components/ai/SkillImport.vue'
import { notifyError } from '@/lib/errorNotifications'
import LibraryDraftActions from '@/components/LibraryDraftActions.vue'
import LibraryReleaseHistory from '@/components/LibraryReleaseHistory.vue'
import PackageBindingsForm from '@/components/PackageBindingsForm.vue'
import PackageTile from '@/components/PackageTile.vue'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import {
  Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { useLibraryPage } from '@/composables/useLibraryPage'
import { PackageBindingsSchema, type LibraryDraftSummary, type LibraryPackageSummary, type PackagePreview } from '@/gen/wormation/v1/flow_package_pb'
import { formatPackageVersion, packageContentsLabel } from '@/lib/packageVersion'
import { useAuthStore } from '@/stores/auth'

const route = useRoute()
const router = useRouter()
const auth = useAuthStore()
const view = computed(() => auth.editor && route.query.view === 'drafts' ? 'drafts' : 'packages')
const query = computed(() => typeof route.query.search === 'string' ? route.query.search : '')
const exactPackage = computed(() => view.value === 'packages' && typeof route.query.package === 'string' ? route.query.package : '')
const search = ref(query.value)
const searchArea = useTemplateRef<HTMLDivElement>('searchArea')
const expanded = ref(new Set<string>())
const summaryRequests = new Map<string, AbortController>()
let searchTimer: ReturnType<typeof setTimeout> | undefined
let dialogTrigger: HTMLElement | undefined

const { items, nextOffset, pending, error, load, restart } = useLibraryPage<LibraryPackageSummary | LibraryDraftSummary>(
  async (offset, signal) => {
    if (view.value === 'drafts') {
      const page = await packageClient.listLibraryDrafts({ search: query.value, offset }, { signal })
      return { items: page.drafts, nextOffset: page.nextOffset }
    }
    const page = await packageClient.listLibraryPackages({
      search: query.value, packageName: exactPackage.value, offset,
    }, { signal })
    return { items: page.packages, nextOffset: page.nextOffset }
  },
)

/** Packages arrive sorted by name, so each namespace forms one run of rows. */
const groups = computed(() => {
  const result: { namespace: string; items: (LibraryPackageSummary | LibraryDraftSummary)[] }[] = []
  for (const item of items.value) {
    const namespace = item.packageName.split('/')[0] ?? ''
    const last = result.at(-1)
    if (last?.namespace === namespace) last.items.push(item)
    else result.push({ namespace, items: [item] })
  }
  return result
})
const replacing = computed(() => pending.value && nextOffset.value === undefined && items.value.length > 0)

const busy = ref(false)
const createOpen = ref(false)
const createForm = useTemplateRef<HTMLFormElement>('createForm')
const createName = ref('')
const createTitle = ref('')
const createSubmitted = ref(false)
const duplicateName = ref('')
const createError = ref('')
const importOpen = ref(false)
const importError = ref('')
const file = ref<File>()
const filePreview = ref<PackagePreview>()
const bindings = ref(create(PackageBindingsSchema, { environment: 'default' }))
const canInstall = computed(() => auth.editor && filePreview.value?.problems.length === 0
  && (bindings.value.credentials?.length ?? 0) === filePreview.value.credentials.length)

const createNameError = computed(() => {
  if (!createSubmitted.value) return ''
  const name = createName.value
  if (!name) return 'Enter a package name.'
  const parts = name.split('/')
  if (parts.length !== 2 || parts.some((part) => !/^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$/.test(part))) {
    return 'Use namespace/name. Each part can contain up to 64 lowercase letters, digits, or hyphens and must start and end with a letter or digit.'
  }
  return duplicateName.value === name ? 'A draft already exists for this package name.' : ''
})

const createTitleError = computed(() => {
  if (!createSubmitted.value) return ''
  if (!createTitle.value) return 'Enter a display title.'
  return new TextEncoder().encode(createTitle.value).length > 120 ? 'Shorten the display title to 120 bytes or fewer.' : ''
})

function abortSummaryRequests() {
  for (const request of summaryRequests.values()) request.abort()
  summaryRequests.clear()
}

watch([view, query, exactPackage, () => auth.editor], ([nextView], [previousView]) => {
  clearTimeout(searchTimer)
  abortSummaryRequests()
  search.value = query.value
  expanded.value = new Set(exactPackage.value ? [exactPackage.value] : [])
  void restart(nextView === previousView)
}, { immediate: true })

onScopeDispose(() => {
  clearTimeout(searchTimer)
  abortSummaryRequests()
})

function updateSearch(value: string) {
  search.value = value
  clearTimeout(searchTimer)
  searchTimer = setTimeout(() => {
    void router.replace({
      name: 'library',
      query: { hideUnused: route.query.hideUnused, view: view.value === 'drafts' ? 'drafts' : undefined, search: search.value.trim() || undefined },
    })
  }, 250)
}

function focusSearch() {
  searchArea.value?.querySelector('input')?.focus()
}

function clearSearch() {
  clearTimeout(searchTimer)
  search.value = ''
  void router.replace({ name: 'library', query: { hideUnused: route.query.hideUnused, view: view.value === 'drafts' ? 'drafts' : undefined } })
  focusSearch()
}

function switchView(value: string | number) {
  if ((value !== 'packages' && value !== 'drafts') || value === view.value) return
  clearTimeout(searchTimer)
  void router.push({ name: 'library', query: {
    hideUnused: route.query.hideUnused,
    view: value === 'drafts' ? 'drafts' : undefined,
    search: search.value.trim() || undefined,
  } })
}

function toggleHistory(packageName: string) {
  if (!expanded.value.delete(packageName)) expanded.value.add(packageName)
}

async function refreshPackage(packageName: string) {
  summaryRequests.get(packageName)?.abort()
  const controller = new AbortController()
  summaryRequests.set(packageName, controller)
  try {
    const { packages } = await packageClient.listLibraryPackages({
      packageName, search: query.value,
    }, { signal: controller.signal })
    if (controller.signal.aborted) return
    const updated = packages[0]
    if (updated) {
      items.value = items.value.map((item) => item.packageName === packageName ? updated : item)
    } else {
      items.value = items.value.filter((item) => item.packageName !== packageName)
      expanded.value.delete(packageName)
      if (nextOffset.value !== undefined) nextOffset.value -= 1
      await nextTick()
      focusSearch()
    }
  } catch (failure) {
    if (!controller.signal.aborted) notifyError('Could not load the package release history', { error: failure })
  } finally {
    if (summaryRequests.get(packageName) === controller) summaryRequests.delete(packageName)
  }
}

function openCreate(event: MouseEvent) {
  dialogTrigger = event.currentTarget instanceof HTMLElement ? event.currentTarget : undefined
  createName.value = ''
  createTitle.value = ''
  createSubmitted.value = false
  duplicateName.value = ''
  createError.value = ''
  createOpen.value = true
}

function openImport(event: MouseEvent) {
  dialogTrigger = event.currentTarget instanceof HTMLElement ? event.currentTarget : undefined
  file.value = undefined
  filePreview.value = undefined
  importError.value = ''
  bindings.value = create(PackageBindingsSchema, { environment: 'default' })
  importOpen.value = true
}

function restoreDialogFocus(event: Event) {
  event.preventDefault()
  if (dialogTrigger?.isConnected) dialogTrigger.focus()
  else focusSearch()
}

function closeWhileBusy(event: Event) {
  if (busy.value) event.preventDefault()
}

async function action(work: () => Promise<void>, errorTarget: typeof createError) {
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

function selectFile(event: Event) {
  if (!(event.target instanceof HTMLInputElement)) return
  file.value = event.target.files?.[0]
  importError.value = ''
  filePreview.value = undefined
  bindings.value = create(PackageBindingsSchema, { environment: 'default' })
}

async function readFile() {
  if (!file.value) throw new Error('Choose a package file.')
  if (file.value.size > 2 * 1024 * 1024) throw new Error('A package file may be at most 2 MiB.')
  return new Uint8Array(await file.value.arrayBuffer())
}

function previewImport() {
  void action(async () => {
    const response = await packageClient.previewPackageImport({ artifact: await readFile() })
    filePreview.value = response.preview
  }, importError)
}

const skillImport = useTemplateRef('skillImport')
function install() {
  void action(async () => {
    const artifact = await readFile()
    const skillChoices = await skillImport.value?.review(JSON.parse(new TextDecoder().decode(artifact)))
    if (!skillChoices) return
    const { summary } = await packageClient.installPackage({ artifact, bindings: { ...bindings.value, skillChoices } })
    const name = summary?.release?.packageName ?? filePreview.value?.summary?.release?.packageName
    importOpen.value = false
    filePreview.value = undefined
    file.value = undefined
    if (name && exactPackage.value !== name) await router.push({ name: 'library', query: { package: name, hideUnused: route.query.hideUnused } })
    else await restart()
    toast.success('Package release installed')
  }, importError)
}

async function focusInvalidCreateField() {
  await nextTick()
  createForm.value?.querySelector<HTMLInputElement>('[aria-invalid="true"]')?.focus()
}

async function createDraft() {
  if (busy.value) return
  createSubmitted.value = true
  createError.value = ''
  if (createNameError.value || createTitleError.value) {
    await focusInvalidCreateField()
    return
  }
  const packageName = createName.value
  await action(async () => {
    try {
      await packageClient.savePackageDraft({ packageName, manifest: { title: createTitle.value } })
    } catch (failure) {
      if (ConnectError.from(failure).code !== Code.AlreadyExists) throw failure
      duplicateName.value = packageName
      return
    }
    createOpen.value = false
    await router.push({ name: 'package-draft', params: { name: packageName }, query: { hideUnused: route.query.hideUnused } })
  }, createError)
  if (createNameError.value) await focusInvalidCreateField()
}

</script>

<template>
  <section
    aria-labelledby="library-title"
    class="space-y-6 p-5 motion-reduce:[&_*]:transition-none"
  >
    <header class="flex flex-wrap items-end justify-between gap-4">
      <div class="space-y-1">
        <h1
          id="library-title"
          class="text-2xl font-semibold"
        >
          Library
        </h1>
        <p class="max-w-prose text-sm text-muted-foreground">
          {{ auth.editor ? 'Find reusable flows, inspect releases, and pick up package drafts.' : 'Find reusable flows and inspect their installed releases.' }}
        </p>
      </div>
      <div
        v-if="auth.editor"
        class="flex flex-wrap gap-2"
      >
        <Button
          variant="outline"
          @click="openImport"
        >
          <Upload /> Import package
        </Button>
        <Button
          class="bg-primary/15 text-foreground hover:bg-primary/25"
          @click="openCreate"
        >
          <Plus /> New package
        </Button>
      </div>
    </header>

    <template v-if="auth.editor">
      <Dialog v-model:open="createOpen">
        <DialogContent
          :show-close-button="!busy"
          class="max-h-[calc(100dvh-2rem)] overflow-y-auto motion-reduce:animate-none motion-reduce:[&_*]:transition-none"
          @escape-key-down="closeWhileBusy"
          @interact-outside="closeWhileBusy"
          @close-auto-focus="restoreDialogFocus"
        >
          <DialogHeader>
            <DialogTitle>New package</DialogTitle>
            <DialogDescription>Create a draft to add flows and define callable entry points.</DialogDescription>
          </DialogHeader>
          <form
            ref="createForm"
            class="grid gap-4"
            novalidate
            @submit.prevent="createDraft"
          >
            <div class="grid gap-1.5 text-sm">
              <label for="create-package-name">Package name</label>
              <Input
                id="create-package-name"
                v-model.trim="createName"
                :aria-invalid="!!createNameError || undefined"
                :aria-describedby="createNameError ? 'create-package-name-error' : 'create-package-name-help'"
                :readonly="busy"
                required
              />
              <p
                v-if="createNameError"
                id="create-package-name-error"
                class="text-xs text-destructive"
              >
                {{ createNameError }}
              </p>
              <p
                v-else
                id="create-package-name-help"
                class="text-xs text-muted-foreground"
              >
                Format: namespace/name
              </p>
            </div>
            <div class="grid gap-1.5 text-sm">
              <label for="create-package-title">Display title</label>
              <Input
                id="create-package-title"
                v-model.trim="createTitle"
                :aria-invalid="!!createTitleError || undefined"
                :aria-describedby="createTitleError ? 'create-package-title-error' : undefined"
                :readonly="busy"
                required
              />
              <p
                v-if="createTitleError"
                id="create-package-title-error"
                class="text-xs text-destructive"
              >
                {{ createTitleError }}
              </p>
            </div>
            <p
              v-if="createError"
              class="text-sm text-destructive"
              role="alert"
            >
              {{ createError }}
            </p>
            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                :disabled="busy"
                @click="createOpen = false"
              >
                Cancel
              </Button>
              <Button
                type="submit"
                class="bg-primary/15 text-foreground hover:bg-primary/25"
                :disabled="busy"
              >
                Create draft
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <Dialog v-model:open="importOpen">
        <SkillImport ref="skillImport" />
        <DialogContent
          :show-close-button="!busy"
          class="max-h-[calc(100dvh-2rem)] overflow-y-auto sm:max-w-2xl motion-reduce:animate-none motion-reduce:[&_*]:transition-none"
          @escape-key-down="closeWhileBusy"
          @interact-outside="closeWhileBusy"
          @close-auto-focus="restoreDialogFocus"
        >
          <DialogHeader>
            <DialogTitle>Import package</DialogTitle>
            <DialogDescription>Preview a package file before installing its release.</DialogDescription>
          </DialogHeader>
          <div class="flex flex-wrap items-end gap-3">
            <div class="grid min-w-0 flex-1 gap-1.5 text-sm">
              <label for="package-import-file">Package JSON file</label>
              <Input
                id="package-import-file"
                type="file"
                accept=".json,application/json"
                :disabled="busy"
                @change="selectFile"
              />
            </div>
            <Button
              variant="outline"
              :disabled="!file || busy"
              @click="previewImport"
            >
              Preview import
            </Button>
          </div>
          <fieldset
            v-if="filePreview"
            :disabled="busy"
            class="min-w-0"
          >
            <PackageBindingsForm
              v-model="bindings"
              :preview="filePreview"
            />
          </fieldset>
          <p
            v-if="importError"
            role="alert"
            class="text-sm text-destructive"
          >
            {{ importError }}
          </p>
          <DialogFooter>
            <Button
              variant="outline"
              :disabled="busy"
              @click="importOpen = false"
            >
              Cancel
            </Button>
            <Button
              v-if="filePreview"
              class="bg-primary/15 text-foreground hover:bg-primary/25"
              :disabled="!canInstall || busy"
              @click="install"
            >
              Install release
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </template>

    <Tabs
      :model-value="view"
      activation-mode="manual"
      class="min-w-0 gap-4"
      @update:model-value="switchView"
    >
      <div class="flex flex-wrap items-center justify-between gap-3 border-b pb-3">
        <TabsList
          v-show="auth.editor"
          aria-label="Library views"
        >
          <TabsTrigger value="packages">
            <Package class="size-4" /> Packages
          </TabsTrigger>
          <TabsTrigger
            v-if="auth.editor"
            value="drafts"
          >
            <FilePenLine class="size-4" /> Drafts
          </TabsTrigger>
        </TabsList>
        <div
          ref="searchArea"
          class="relative w-full sm:max-w-sm"
        >
          <Search
            aria-hidden="true"
            class="pointer-events-none absolute top-2.5 left-3 size-4 text-muted-foreground"
          />
          <Input
            :model-value="search"
            aria-label="Search library"
            placeholder="Search by name or title"
            class="pr-10 pl-9"
            @update:model-value="updateSearch(String($event))"
          />
          <Button
            v-if="search"
            size="icon-sm"
            variant="ghost"
            aria-label="Clear search"
            class="absolute top-0.5 right-0.5"
            @click="clearSearch"
          >
            <X />
          </Button>
        </div>
      </div>

      <TabsContent
        :value="view"
        class="min-w-0 space-y-4"
      >
        <div
          v-if="exactPackage"
          class="flex flex-wrap items-center gap-x-3 gap-y-1 text-sm text-muted-foreground"
        >
          <span class="min-w-0 [overflow-wrap:anywhere]">Showing <code>{{ exactPackage }}</code></span>
          <Button
            size="sm"
            variant="ghost"
            @click="clearSearch"
          >
            Show all packages
          </Button>
        </div>
        <div
          v-if="items.length"
          class="space-y-6 transition-opacity"
          :class="{ 'opacity-60': replacing }"
          :aria-busy="replacing"
        >
          <section
            v-for="group in groups"
            :key="group.namespace"
            :aria-labelledby="`namespace-${group.namespace}`"
          >
            <h2
              :id="`namespace-${group.namespace}`"
              :class="groups.length > 1 ? 'mb-2 text-sm font-medium text-muted-foreground wrap-anywhere' : 'sr-only'"
            >
              {{ group.namespace }}
            </h2>
            <ul class="divide-y overflow-hidden rounded-lg border">
              <li
                v-for="item in group.items"
                :key="item.packageName"
                class="min-w-0"
              >
                <template v-if="item.$typeName === 'wormation.v1.LibraryPackageSummary'">
                  <div class="relative flex flex-wrap items-start gap-x-6 gap-y-3 px-4 py-4 hover:bg-muted/50 sm:px-5">
                    <div class="flex min-w-0 flex-[1_1_20rem] items-start gap-3">
                      <ChevronRight
                        aria-hidden="true"
                        class="mt-3.5 size-4 shrink-0 text-muted-foreground transition-transform"
                        :class="{ 'rotate-90': expanded.has(item.packageName) }"
                      />
                      <PackageTile
                        :package-name="item.packageName"
                        :icon="item.icon"
                      />
                      <div class="grid min-w-0 flex-1 gap-x-8 gap-y-2 wrap-anywhere lg:grid-cols-[14rem_minmax(0,1fr)] xl:grid-cols-[20rem_minmax(0,1fr)]">
                        <h3>
                          <!-- The button covers the row; the row's own actions sit above it. -->
                          <button
                            type="button"
                            :aria-expanded="expanded.has(item.packageName)"
                            :aria-controls="`history-${item.packageName}`"
                            class="text-left outline-none after:absolute after:inset-0 focus-visible:after:ring-2 focus-visible:after:ring-ring focus-visible:after:ring-inset"
                            @click="toggleHistory(item.packageName)"
                          >
                            <span class="block text-lg leading-6 font-semibold">{{ item.title }}</span>
                            <code class="block text-xs leading-5 text-muted-foreground">{{ item.packageName }}</code>
                          </button>
                        </h3>
                        <div class="space-y-1.5 lg:pt-0.5">
                          <p
                            v-if="item.description"
                            class="max-w-prose text-sm"
                            :class="{ 'line-clamp-2': !expanded.has(item.packageName) }"
                          >
                            {{ item.description }}
                          </p>
                          <div class="flex flex-wrap items-center gap-x-4 gap-y-1 text-sm text-muted-foreground">
                            <Badge
                              v-if="item.allReleasesDeprecated"
                              variant="outline"
                              class="text-muted-foreground"
                            >
                              All releases deprecated
                            </Badge>
                            <span>{{ item.allReleasesDeprecated ? 'Last release' : 'Latest' }}
                              <span class="font-medium text-foreground tabular-nums">{{ formatPackageVersion(item.version) }}</span></span>
                            <span>{{ packageContentsLabel(item.memberCount, item.entryCount) }}</span>
                            <span
                              v-if="item.hasDraft"
                              class="flex items-center gap-1.5"
                            >
                              <FilePenLine
                                aria-hidden="true"
                                class="size-3.5"
                              /> Has a draft
                            </span>
                          </div>
                        </div>
                      </div>
                    </div>
                    <div
                      v-if="auth.editor"
                      class="relative flex flex-wrap items-center gap-2 empty:hidden"
                    >
                      <LibraryDraftActions
                        :package-name="item.packageName"
                        :has-draft="!!item.hasDraft"
                        :latest="item.latestAvailable"
                        @changed="refreshPackage"
                      />
                    </div>
                  </div>
                  <div :id="`history-${item.packageName}`">
                    <LibraryReleaseHistory
                      v-if="expanded.has(item.packageName)"
                      :package-name="item.packageName"
                      :summary="item"
                      :can-edit="auth.editor"
                      :has-draft="item.hasDraft"
                      @changed="refreshPackage"
                    />
                  </div>
                </template>
                <div
                  v-else
                  class="flex flex-wrap items-start gap-x-6 gap-y-3 px-4 py-4 sm:px-5"
                >
                  <div class="flex min-w-0 flex-[1_1_20rem] items-start gap-3">
                    <PackageTile
                      :package-name="item.packageName"
                      :icon="item.icon"
                    />
                    <div class="grid min-w-0 flex-1 gap-x-8 gap-y-2 wrap-anywhere lg:grid-cols-[14rem_minmax(0,1fr)] xl:grid-cols-[20rem_minmax(0,1fr)]">
                      <div>
                        <h3 class="text-lg leading-6 font-semibold">
                          {{ item.title }}
                        </h3>
                        <code class="block text-xs leading-5 text-muted-foreground">{{ item.packageName }}</code>
                      </div>
                      <div class="space-y-1.5 lg:pt-0.5">
                        <p
                          v-if="item.description"
                          class="line-clamp-2 max-w-prose text-sm"
                        >
                          {{ item.description }}
                        </p>
                        <div class="flex flex-wrap items-center gap-x-4 gap-y-1 text-sm text-muted-foreground">
                          <template v-if="item.hasInstalledRelease">
                            <span v-if="item.latestAvailable">Latest release
                              <span class="font-medium text-foreground tabular-nums">{{ formatPackageVersion(item.latestAvailable.version) }}</span></span>
                            <span v-else>All releases deprecated</span>
                            <RouterLink
                              :to="{ name: 'library', query: { package: item.packageName, hideUnused: route.query.hideUnused } }"
                              class="text-primary-text hover:underline"
                            >
                              View releases
                            </RouterLink>
                          </template>
                          <span v-else>No installed release</span>
                        </div>
                      </div>
                    </div>
                  </div>
                  <div class="flex flex-wrap items-center gap-2">
                    <LibraryDraftActions
                      :package-name="item.packageName"
                      has-draft
                      drafts-view
                      :latest="item.latestAvailable"
                      @changed="restart()"
                    />
                  </div>
                </div>
              </li>
            </ul>
          </section>
        </div>

        <p
          v-if="pending"
          role="status"
          :class="replacing ? 'sr-only' : 'text-sm text-muted-foreground'"
        >
          {{ view === 'packages' ? 'Loading packages…' : 'Loading drafts…' }}
        </p>
        <div
          v-else-if="error"
          class="flex flex-wrap items-center gap-3"
        >
          <p
            role="alert"
            class="text-sm text-destructive"
          >
            {{ error }}
          </p>
          <Button
            size="sm"
            variant="outline"
            @click="load(nextOffset)"
          >
            Retry {{ view }}
          </Button>
        </div>
        <div
          v-else-if="!items.length && nextOffset === undefined"
          class="space-y-2 rounded-lg border border-dashed bg-muted/20 p-5 sm:p-8"
        >
          <template v-if="query || exactPackage">
            <h2 class="font-semibold">
              {{ exactPackage ? 'Package not installed' : `No ${view} match your search` }}
            </h2>
            <Button
              size="sm"
              variant="outline"
              @click="clearSearch"
            >
              {{ exactPackage ? 'Browse packages' : 'Clear search' }}
            </Button>
          </template>
          <template v-else-if="view === 'packages'">
            <h2 class="font-semibold">
              No packages installed
            </h2>
            <p class="text-sm text-muted-foreground">
              {{ auth.editor ? 'Import a package file or publish a draft to add your first package.' : 'Installed packages will appear here.' }}
            </p>
            <Button
              v-if="auth.editor"
              size="sm"
              variant="outline"
              @click="openImport"
            >
              Import package
            </Button>
          </template>
          <template v-else>
            <h2 class="font-semibold">
              No package drafts
            </h2>
            <p class="text-sm text-muted-foreground">
              Create a package draft to start grouping flows and defining entry points.
            </p>
            <Button
              size="sm"
              variant="outline"
              @click="openCreate"
            >
              New package
            </Button>
          </template>
        </div>
        <Button
          v-else-if="nextOffset !== undefined"
          size="sm"
          variant="outline"
          @click="load(nextOffset)"
        >
          More {{ view }}
        </Button>
      </TabsContent>
    </Tabs>
  </section>
</template>
