<script setup lang="ts">
import { ChevronLeft, ChevronRight, ChevronsLeft, RefreshCw } from '@lucide/vue'
import { computed, nextTick, ref, shallowRef, useTemplateRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { errorMessage, runClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { formatTime } from '@/flow/runview'
import { ApprovalInboxTab as Tab, ApprovalStatus, type ListApprovalsResponse, type RunApproval } from '@/gen/wormation/v1/run_pb'
import { useAuthStore } from '@/stores/auth'
import { useApprovalNotices } from '@/stores/approvalNotices'
import ApprovalReview from './ApprovalReview.vue'
import { approvalStatus, shortTime } from './approvalStatus'
import { groupByDay } from './executionStats'

const tabs = [
  { value: Tab.PENDING, key: 'pending', label: 'Pending', empty: 'No pending approvals.' },
  { value: Tab.COMPLETED, key: 'completed', label: 'Completed', empty: 'No completed approvals.' },
  { value: Tab.EXPIRED, key: 'expired', label: 'Expired & cancelled', empty: 'No expired or cancelled approvals.' },
] as const
const pageSize = 30

function tabFor(row: RunApproval) {
  switch (row.status) {
    case ApprovalStatus.APPROVED:
    case ApprovalStatus.REJECTED:
    case ApprovalStatus.CUSTOM: return tabs[1]
    case ApprovalStatus.CLOSED:
    case ApprovalStatus.TIMEOUT: return tabs[2]
    default: return tabs[0]
  }
}

const auth = useAuthStore()
const notices = useApprovalNotices()
const review = useTemplateRef('review')
const arrivals = ref(false)
watch(() => notices.arrival, id => {
  arrivals.value = !!id && !page.value?.approvals.some(a => a.id === id)
})
const route = useRoute()
const router = useRouter()
const page = shallowRef<ListApprovalsResponse>()
const linkedReview = shallowRef<RunApproval>()
const failure = ref('')
const refresh = ref(0)
const requestedTab = computed(() => tabs.find(t => t.key === route.query.tab))
const active = shallowRef<typeof tabs[number]>(requestedTab.value ?? tabs[0])
const legacy = ref(false)
const runId = computed(() => typeof route.query.run === 'string' ? route.query.run : '')
const offset = computed(() => Math.floor(Math.min(100000, Math.max(0, Number(route.query.offset) || 0)) / pageSize) * pageSize)
const selected = computed(() => route.query.request === undefined
  ? page.value?.approvals[0] : page.value?.approvals.find(a => a.id === route.query.request) ?? linkedReview.value)
const days = computed(() => groupByDay(page.value?.approvals ?? []))
function navigate(request?: string, start = offset.value, tab = active.value) {
  void router.replace({ query: {
    run: runId.value || undefined, offset: start || undefined, request, tab: legacy.value ? undefined : tab.key,
  } })
}
function changeTab(value: string | number) {
  const next = tabs.find(t => t.key === value)
  if (next && next !== active.value) navigate(undefined, 0, next)
}
function updateReview(row: RunApproval) {
  if (!page.value || selected.value?.id !== row.id) return
  const tab = tabFor(row)
  if (selected.value.status !== row.status) notices.refresh()
  if (!legacy.value && tab !== active.value) {
    // Keep the decision visible in its new tab, even on a run-only link.
    navigate(row.id, 0, tab)
    return
  }
  if (linkedReview.value) linkedReview.value = row
  else page.value = { ...page.value, approvals: page.value.approvals.map(a => a.id === row.id ? row : a) }
}
watch([runId, offset, refresh, () => auth.user?.tenantId, () => auth.operator, () => auth.tenantContextStale,
  () => auth.switchingTenant, () => auth.user?.id, () => route.query.request, requestedTab],
  async ([run, start, , , allowed, stale, switching, , request, tab], _, cleanup) => {
    active.value = tab ?? tabs[0]
    page.value = undefined
    linkedReview.value = undefined
    arrivals.value = false
    failure.value = ''
    if (!allowed || stale || switching) {
      failure.value = 'Sign in to the active tenant to view your assignments.'
      return
    }
    const controller = new AbortController()
    cleanup(() => controller.abort())
    try {
      if (request !== undefined && (typeof request !== 'string' || !request)) {
        failure.value = 'Request unavailable.'
        return
      }
      const { signal } = controller
      const list = (filter: Tab) => runClient.listApprovals({ runId: run, offset: start, tab: filter }, { signal })
      let result = await list(active.value.value)
      if (signal.aborted) return
      legacy.value = result.tab === Tab.UNSPECIFIED
      // Older run-only links used the first pending or most recent closed review.
      if (!legacy.value && run && !tab && !start && !request && !result.approvals.length) {
        const latest = (await list(Tab.UNSPECIFIED)).approvals[0]
        if (signal.aborted) return
        if (latest) {
          active.value = tabFor(latest)
          result = await list(active.value.value)
        }
      }
      // An exact link can point to another page or a now-closed request.
      if (typeof request === 'string' && !result.approvals.some(a => a.id === request)) {
        const { approval } = await runClient.getApprovalReview({ approvalId: request }, { signal: controller.signal })
        if (controller.signal.aborted) return
        if (!approval || approval.id !== request || (run && approval.runId !== run)) {
          failure.value = 'Request unavailable.'
          return
        }
        if (!legacy.value && tabFor(approval) !== active.value) {
          active.value = tabFor(approval)
          result = await list(active.value.value)
        }
        if (signal.aborted) return
        // Keep a linked review outside the page if new arrivals shifted it.
        if (!result.approvals.some(a => a.id === request)) linkedReview.value = approval
      }
      if (signal.aborted) return
      page.value = result
      await nextTick()
      if (!controller.signal.aborted && route.query.request) document.getElementById('current-approval')?.focus()
    } catch (error) {
      if (!controller.signal.aborted) failure.value = errorMessage(error)
    }
  }, { immediate: true })
</script>

<template>
  <main class="p-5">
    <header class="flex flex-wrap items-center gap-3 pb-4">
      <h1 class="text-2xl font-semibold">
        Approvals
      </h1>
      <RouterLink
        class="ms-auto text-sm text-primary-text underline"
        to="/profile#notifications"
      >Notification settings</RouterLink>
      <Button
        variant="outline"
        @click="refresh++; notices.refresh()"
      >
        <RefreshCw /> Refresh
      </Button>
    </header>
    <Tabs
      :model-value="active.key"
      @update:model-value="changeTab"
    >
      <TabsList
        v-if="!legacy"
        aria-label="Approval status"
        class="h-auto max-w-full"
      >
        <TabsTrigger
          v-for="tab in tabs"
          :key="tab.key"
          :value="tab.key"
          class="min-h-8 flex-auto whitespace-normal px-1.5 text-xs sm:px-3 sm:text-sm"
        >
          {{ tab.label }}
          <span
            v-if="tab.value === Tab.PENDING && !runId && notices.badge"
            class="font-semibold tabular-nums text-primary-text"
          >
            {{ notices.badge }}
          </span>
        </TabsTrigger>
      </TabsList>
      <TabsContent
        :value="active.key"
        class="border-t"
      >
        <RouterLink
          v-if="arrivals && review?.editing"
          class="my-2 block text-sm text-primary-text underline"
          to="/approvals"
          target="_blank"
          rel="noopener"
        >
          Show new approvals in another tab
        </RouterLink>
        <Button
          v-else-if="arrivals"
          class="my-2"
          variant="outline"
          @click="router.push('/approvals'); refresh++"
        >
          Show new approvals
        </Button>
        <RouterLink
          v-if="runId"
          :to="{ name: 'approvals', query: { tab: legacy ? undefined : active.key } }"
          class="block py-3 text-sm text-primary-text underline"
        >
          Show approvals for all runs
        </RouterLink>
        <p
          v-if="failure"
          role="alert"
        >
          {{ failure }}
          <RouterLink
            v-if="route.query.request && auth.tenants.length > 1"
            class="block underline"
            :to="{ name: 'select-tenant', query: { redirect: route.fullPath } }"
          >Check another tenant</RouterLink>
        </p>
        <p
          v-else-if="!page"
          role="status"
        >
          Loading approvals…
        </p>
        <div
          v-else
          class="grid text-sm md:grid-cols-[20rem_minmax(0,1fr)]"
        >
          <nav
            aria-label="Assigned to you"
            class="min-w-0 border-b py-4 md:border-r md:border-b-0 md:pr-4"
          >
            <p
              v-if="linkedReview"
              id="current-approval"
              tabindex="-1"
              class="mb-2 rounded-md border-l-2 border-primary bg-muted p-3 wrap-anywhere"
            >
              Linked review outside this page: {{ linkedReview.prompt }}
            </p>
            <div
              role="group"
              aria-label="Requests on this page"
              class="max-h-44 overflow-y-auto md:max-h-[clamp(11rem,100dvh-21rem,68vh)]"
            >
              <!-- Older servers list pending requests first, so a day can repeat. -->
              <section
                v-for="(day, index) in days"
                :key="index"
                class="not-first:mt-4"
              >
                <h2 class="px-3 pb-1 text-xs font-medium text-muted-foreground">
                  {{ day.label }}
                </h2>
                <button
                  v-for="row in day.rows"
                  :id="row.id === selected?.id ? 'current-approval' : undefined"
                  :key="row.id"
                  type="button"
                  class="block w-full rounded-md border-l-2 border-transparent px-3 py-2.5 text-left hover:bg-muted focus-visible:outline-offset-[-2px] aria-current:border-primary aria-current:bg-muted"
                  :aria-current="row.id === selected?.id ? 'true' : undefined"
                  @click="navigate(row.id)"
                >
                  <span class="flex items-baseline gap-2">
                    <span class="line-clamp-2 min-w-0 font-medium wrap-anywhere">{{ row.preview.trim() || row.prompt }}</span>
                    <time
                      class="ml-auto shrink-0 text-xs tabular-nums text-muted-foreground"
                      :datetime="row.createdAt"
                      :title="formatTime(row.createdAt)"
                    >{{ shortTime(row.createdAt) }}</time>
                  </span>
                  <span class="block truncate text-xs text-muted-foreground">{{ row.preview.trim() ? row.prompt : row.flowName }}</span>
                  <span
                    v-if="row.status !== ApprovalStatus.PENDING || row.mode === 'manual'"
                    class="mt-1 flex items-center gap-1 text-xs"
                  >
                    <template v-if="row.status !== ApprovalStatus.PENDING">
                      <component
                        :is="approvalStatus(row).icon"
                        class="size-3.5 shrink-0"
                        :class="approvalStatus(row).color"
                        aria-hidden="true"
                      />
                      <span class="truncate">{{ row.status === ApprovalStatus.CUSTOM && row.outcome ? row.outcome.replaceAll('_', ' ') : approvalStatus(row).label }}</span>
                    </template>
                    <span
                      v-if="row.mode === 'manual'"
                      class="ml-auto text-muted-foreground"
                    >Manual run</span>
                  </span>
                </button>
              </section>
            </div>
            <div
              v-if="offset || page.approvals.length"
              role="group"
              aria-label="Approval pages"
              class="mt-3 flex items-center justify-between gap-1 border-t pt-3"
            >
              <span
                class="text-xs tabular-nums text-muted-foreground"
                aria-live="polite"
              >Page {{ offset / pageSize + 1 }}</span>
              <div class="flex items-center gap-1">
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label="First page"
                  title="First page"
                  :disabled="!offset"
                  @click="navigate(undefined, 0)"
                >
                  <ChevronsLeft />
                </Button>
                <Button
                  size="icon-sm"
                  variant="outline"
                  aria-label="Previous page"
                  title="Previous page"
                  :disabled="!offset"
                  @click="navigate(undefined, offset - pageSize)"
                >
                  <ChevronLeft />
                </Button>
                <Button
                  size="icon-sm"
                  variant="outline"
                  aria-label="Next page"
                  title="Next page"
                  :disabled="page.nextOffset === undefined"
                  @click="navigate(undefined, page.nextOffset)"
                >
                  <ChevronRight />
                </Button>
              </div>
            </div>
          </nav>
          <ApprovalReview
            v-if="selected"
            ref="review"
            :key="selected.id"
            :initial="selected"
            :offset="offset"
            :filtered="!!runId"
            :user-id="auth.user?.id"
            @update="updateReview"
            @unavailable="page = undefined; failure = 'Request unavailable. Refresh to reload your assignments.'"
          />
          <p
            v-else
            class="p-6"
          >
            {{ offset ? 'No more approvals on this page.' : legacy ? 'No workflow requests on this page.' : active.empty }}
          </p>
        </div>
      </TabsContent>
    </Tabs>
  </main>
</template>
