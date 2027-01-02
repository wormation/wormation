<script setup lang="ts">
import {
  Copy,
  HelpCircle,
  LayoutDashboard,
  LayoutGrid,
  List,
  Plus,
  Search,
  Trash2,
} from '@lucide/vue'
import { onMounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { dashboardClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { useConfirm } from '@/composables/useConfirm'
import type { DashboardSummary } from '@/gen/wormation/v1/dashboard_pb'
import { emptyDefinition } from '@/lib/dashboards'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const router = useRouter()
const confirm = useConfirm()

const dashboards = ref<DashboardSummary[]>([])
const loading = ref(true)
const search = ref('')
const viewMode = ref<'grid' | 'table'>('grid')
const createOpen = ref(false)
const newName = ref('')
const newDescription = ref('')
const creating = ref(false)
let searchTimer: ReturnType<typeof setTimeout> | undefined

async function load() {
  loading.value = true
  try {
    const res = await dashboardClient.listDashboards({ search: search.value })
    dashboards.value = res.dashboards
  } catch (err) {
    toast.error(errorMessage(err))
  } finally {
    loading.value = false
  }
}

watch(search, () => {
  clearTimeout(searchTimer)
  searchTimer = setTimeout(() => { void load() }, 250)
})

async function createDashboard() {
  if (!newName.value.trim()) return
  creating.value = true
  try {
    const res = await dashboardClient.saveDashboard({
      name: newName.value.trim(),
      description: newDescription.value.trim(),
      definitionJson: JSON.stringify(emptyDefinition()),
    })
    createOpen.value = false
    newName.value = ''
    newDescription.value = ''
    if (res.dashboard) {
      await router.push({ name: 'dashboard', params: { id: res.dashboard.id }, query: { edit: '1' } })
    }
  } catch (err) {
    toast.error(errorMessage(err))
  } finally {
    creating.value = false
  }
}

async function duplicate(item: DashboardSummary) {
  try {
    const res = await dashboardClient.duplicateDashboard({
      sourceId: item.id,
      name: `${item.name} (copy)`,
    })
    toast.success('Dashboard duplicated')
    if (res.dashboard) {
      await router.push({ name: 'dashboard', params: { id: res.dashboard.id } })
    }
  } catch (err) {
    toast.error(errorMessage(err))
  }
}

async function remove(item: DashboardSummary) {
  if (!await confirm({
    title: 'Delete dashboard',
    message: `Delete "${item.name}"? This cannot be undone.`,
    confirmLabel: 'Delete',
    destructive: true,
  })) return
  try {
    await dashboardClient.deleteDashboard({ id: item.id })
    toast.success('Dashboard deleted')
    await load()
  } catch (err) {
    toast.error(errorMessage(err))
  }
}

function formatDate(iso: string): string {
  const date = new Date(iso)
  return Number.isNaN(date.getTime()) ? iso : date.toLocaleString()
}

onMounted(() => { void load() })
</script>

<template>
  <div class="flex flex-col gap-6 p-5">
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div>
        <h1 class="flex items-center gap-2 text-2xl font-semibold tracking-tight">
          <LayoutDashboard class="size-6 text-primary-text" />
          Dashboards
        </h1>
        <p class="text-sm text-muted-foreground">
          Monitor KV Store readings alongside charts from Internal Tables and connected databases.
        </p>
      </div>
      <div class="flex items-center gap-2">
        <RouterLink :to="{ name: 'guide', params: { topic: ['dashboards'] } }">
          <Button
            variant="ghost"
            size="sm"
            class="gap-1.5"
          >
            <HelpCircle class="size-4" /> Help
          </Button>
        </RouterLink>
        <Button
          v-if="auth.editor"
          class="gap-1.5"
          @click="createOpen = true"
        >
          <Plus class="size-4" /> New dashboard
        </Button>
      </div>
    </div>

    <div class="flex flex-wrap items-center justify-between gap-2">
      <div class="relative w-full max-w-sm flex-1">
        <Search class="pointer-events-none absolute left-2.5 top-2.5 size-4 text-muted-foreground" />
        <Input
          v-model="search"
          placeholder="Search dashboards…"
          class="pl-8"
        />
      </div>
      <div class="inline-flex overflow-hidden rounded-md border">
        <button
          type="button"
          class="flex items-center gap-1 px-2.5 py-1.5 text-xs transition-colors"
          :class="viewMode === 'grid' ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground hover:bg-muted/50'"
          aria-label="Card view"
          @click="viewMode = 'grid'"
        >
          <LayoutGrid class="size-3.5" /> Cards
        </button>
        <button
          type="button"
          class="flex items-center gap-1 border-l px-2.5 py-1.5 text-xs transition-colors"
          :class="viewMode === 'table' ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground hover:bg-muted/50'"
          aria-label="List view"
          @click="viewMode = 'table'"
        >
          <List class="size-3.5" /> List
        </button>
      </div>
    </div>

    <div
      v-if="loading"
      class="rounded-lg border p-12 text-center text-sm text-muted-foreground"
    >
      Loading dashboards…
    </div>
    <div
      v-else-if="!dashboards.length"
      class="rounded-xl border border-dashed bg-muted/15 p-12 text-center"
    >
      <LayoutDashboard class="mx-auto size-8 text-muted-foreground/60" />
      <p class="mt-3 text-sm font-medium">
        No dashboards yet
      </p>
      <p class="mt-1 text-sm text-muted-foreground">
        Create a dashboard with KV Store readings, Internal Tables or connected databases.
      </p>
      <Button
        v-if="auth.editor"
        class="mt-4 gap-1.5"
        @click="createOpen = true"
      >
        <Plus class="size-4" /> New dashboard
      </Button>
    </div>

    <div
      v-else-if="viewMode === 'grid'"
      class="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3 2xl:grid-cols-4"
    >
      <article
        v-for="item in dashboards"
        :key="item.id"
        class="group flex flex-col justify-between rounded-xl border bg-card p-5 transition-colors hover:border-primary/50"
      >
        <div class="min-w-0">
          <div class="flex items-start justify-between gap-2">
            <RouterLink
              :to="{ name: 'dashboard', params: { id: item.id } }"
              class="truncate text-base font-semibold text-foreground hover:text-primary-text"
            >
              {{ item.name }}
            </RouterLink>
            <span class="shrink-0 rounded-full border px-2 py-0.5 text-[11px] text-muted-foreground tabular-nums">
              {{ item.panelCount }} panel{{ item.panelCount === 1 ? '' : 's' }}
            </span>
          </div>
          <p class="mt-1.5 line-clamp-2 min-h-10 text-sm text-muted-foreground">
            {{ item.description || 'No description' }}
          </p>
        </div>

        <div class="mt-4 flex items-center justify-between border-t pt-3 text-xs text-muted-foreground">
          <span class="tabular-nums">{{ formatDate(item.updatedAt) }}</span>
          <div
            v-if="auth.editor"
            class="flex items-center gap-0.5"
          >
            <Button
              size="icon"
              variant="ghost"
              class="size-7"
              title="Duplicate dashboard"
              aria-label="Duplicate dashboard"
              @click="duplicate(item)"
            >
              <Copy class="size-3.5" />
            </Button>
            <Button
              size="icon"
              variant="ghost"
              class="size-7 text-destructive"
              title="Delete dashboard"
              aria-label="Delete dashboard"
              @click="remove(item)"
            >
              <Trash2 class="size-3.5" />
            </Button>
          </div>
        </div>
      </article>
    </div>

    <div
      v-else
      class="overflow-hidden rounded-lg border bg-card"
    >
      <table class="w-full border-collapse text-sm">
        <thead>
          <tr class="border-b text-left text-xs font-medium text-muted-foreground">
            <th class="px-4 py-2.5">
              Name
            </th>
            <th class="hidden px-4 py-2.5 md:table-cell">
              Description
            </th>
            <th class="px-4 py-2.5">
              Panels
            </th>
            <th class="px-4 py-2.5">
              Last updated
            </th>
            <th
              v-if="auth.editor"
              class="px-4 py-2.5 text-right"
            >
              Actions
            </th>
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="item in dashboards"
            :key="item.id"
            class="border-b last:border-0 hover:bg-muted/40"
          >
            <td class="px-4 py-3 font-medium">
              <RouterLink
                :to="{ name: 'dashboard', params: { id: item.id } }"
                class="text-primary-text hover:underline"
              >
                {{ item.name }}
              </RouterLink>
            </td>
            <td class="hidden max-w-md truncate px-4 py-3 text-muted-foreground md:table-cell">
              {{ item.description || '—' }}
            </td>
            <td class="px-4 py-3 tabular-nums">
              {{ item.panelCount }}
            </td>
            <td class="px-4 py-3 text-muted-foreground tabular-nums">
              {{ formatDate(item.updatedAt) }}
            </td>
            <td
              v-if="auth.editor"
              class="px-4 py-3 text-right"
            >
              <div class="inline-flex items-center gap-1">
                <Button
                  size="icon"
                  variant="ghost"
                  class="size-8"
                  title="Duplicate dashboard"
                  aria-label="Duplicate dashboard"
                  @click="duplicate(item)"
                >
                  <Copy class="size-4" />
                </Button>
                <Button
                  size="icon"
                  variant="ghost"
                  class="size-8 text-destructive"
                  title="Delete dashboard"
                  aria-label="Delete dashboard"
                  @click="remove(item)"
                >
                  <Trash2 class="size-4" />
                </Button>
              </div>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <Dialog v-model:open="createOpen">
      <DialogContent class="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>New dashboard</DialogTitle>
          <DialogDescription>
            Give your dashboard a name and optional description.
          </DialogDescription>
        </DialogHeader>
        <div class="space-y-3 py-2">
          <div class="space-y-1">
            <Label>Name</Label>
            <Input
              v-model="newName"
              placeholder="Orders overview"
              @keydown.enter="createDashboard"
            />
          </div>
          <div class="space-y-1">
            <Label>Description</Label>
            <Textarea
              v-model="newDescription"
              rows="2"
              placeholder="Key metrics over time"
            />
          </div>
        </div>
        <DialogFooter>
          <Button
            variant="outline"
            @click="createOpen = false"
          >
            Cancel
          </Button>
          <Button
            :disabled="!newName.trim() || creating"
            @click="createDashboard"
          >
            Create
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  </div>
</template>
