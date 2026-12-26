<script setup lang="ts">
import { RefreshCw } from '@lucide/vue'
import { computed, nextTick, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { errorMessage, runClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { formatTime } from '@/flow/runview'
import { ApprovalStatus, type ListApprovalsResponse } from '@/gen/wormation/v1/run_pb'
import { useAuthStore } from '@/stores/auth'
import ApprovalReview from './ApprovalReview.vue'

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const page = shallowRef<ListApprovalsResponse>()
const failure = ref('')
const refresh = ref(0)
const runId = computed(() => typeof route.query.run === 'string' ? route.query.run : '')
const offset = computed(() => Math.min(100000, Math.max(0, Math.trunc(Number(route.query.offset) || 0))))
const selected = computed(() => page.value?.approvals.find(a => a.id === route.query.request) ?? page.value?.approvals[0])
function navigate(request?: string, start = offset.value) {
  void router.replace({ query: { run: runId.value || undefined, offset: start || undefined, request } })
}
watch([runId, offset, refresh, () => auth.user?.tenantId, () => auth.operator, () => auth.tenantContextStale,
  () => auth.switchingTenant, () => auth.user?.id],
  async ([run, start, , , allowed, stale, switching], _, cleanup) => {
    page.value = undefined
    failure.value = ''
    if (!allowed || stale || switching) {
      failure.value = 'Sign in to the active tenant to view your assignments.'
      return
    }
    const controller = new AbortController()
    cleanup(() => controller.abort())
    try {
      const result = await runClient.listApprovals({ runId: run, offset: start }, { signal: controller.signal })
      if (controller.signal.aborted) return
      // Other decisions can move the selected assignment off this page
      // while its execution is open. Never silently select another request.
      const request = route.query.request
      if (typeof request === 'string' && !result.approvals.some(a => a.id === request)) {
        const { approval } = await runClient.getApprovalReview({ approvalId: request }, { signal: controller.signal })
        if (controller.signal.aborted) return
        if (!approval || approval.id !== request || (run && approval.runId !== run)) {
          failure.value = 'Request unavailable.'
          return
        }
        result.approvals.unshift(approval)
      }
      page.value = result
      await nextTick()
      if (!controller.signal.aborted && route.query.request) document.getElementById('current-approval')?.focus()
    } catch (error) {
      if (!controller.signal.aborted) failure.value = errorMessage(error)
    }
  }, { immediate: true })
</script>

<template>
  <main class="mx-auto w-full max-w-6xl px-4 py-6 sm:px-8">
    <header class="flex items-center justify-between border-b pb-4">
      <h1 class="text-2xl font-semibold">
        Approvals
      </h1>
      <Button
        variant="outline"
        @click="refresh++"
      >
        <RefreshCw /> Refresh
      </Button>
    </header>
    <RouterLink
      v-if="runId"
      :to="{ name: 'approvals' }"
      class="block py-3 text-sm text-primary-text underline"
    >
      Show approvals for all runs
    </RouterLink>
    <p
      v-if="failure"
      role="alert"
    >
      {{ failure }}
    </p>
    <p
      v-else-if="!page"
      role="status"
    >
      Loading approvals…
    </p>
    <div
      v-else
      class="grid text-sm md:grid-cols-[17rem_minmax(0,1fr)]"
    >
      <nav
        aria-label="Assigned to you"
        class="min-w-0 border-b py-4 md:border-r md:border-b-0 md:pr-4"
      >
        <h2 class="mb-3 font-semibold">
          Assigned to you
        </h2>
        <div class="max-h-44 overflow-y-auto md:max-h-[68vh]">
          <button
            v-for="row in page.approvals"
            :id="row.id === selected?.id ? 'current-approval' : undefined"
            :key="row.id"
            type="button"
            class="block w-full rounded-md border-l-2 border-transparent p-3 text-left hover:bg-muted focus-visible:outline-offset-[-2px] aria-current:border-primary aria-current:bg-muted"
            :aria-current="row.id === selected?.id ? 'true' : undefined"
            @click="navigate(row.id)"
          >
            <span class="flex items-baseline gap-2 font-medium">
              <span class="truncate">{{ row.prompt }}</span>
              <span class="ml-auto text-xs tabular-nums">{{ row.flowVersion ? `v${row.flowVersion}` : row.mode === 'manual' ? 'Manual' : 'Unknown' }}</span>
            </span>
            <span class="text-xs text-muted-foreground">{{ formatTime(row.createdAt) }} {{ row.status === ApprovalStatus.PENDING ? '' : '· Closed' }}</span>
          </button>
        </div>
        <div
          v-if="offset || page.nextOffset !== undefined"
          class="mt-4 flex justify-between"
        >
          <Button
            size="sm"
            variant="outline"
            :disabled="!offset"
            @click="navigate(undefined, Math.max(offset - 30, 0))"
          >
            Previous
          </Button>
          <Button
            size="sm"
            variant="outline"
            :disabled="page.nextOffset === undefined"
            @click="navigate(undefined, page.nextOffset)"
          >
            Next
          </Button>
        </div>
      </nav>
      <ApprovalReview
        v-if="selected"
        :key="selected.id"
        :initial="selected"
        :offset="offset"
        :filtered="!!runId"
        @update="row => { if (page) page = { ...page, approvals: page.approvals.map(a => a.id === row.id ? row : a) } }"
        @unavailable="page = undefined; failure = 'Request unavailable. Refresh to reload your assignments.'"
      />
      <p
        v-else
        class="p-6"
      >
        {{ runId ? 'No request for this run is assigned to you.' : 'No workflow requests on this page.' }}
      </p>
    </div>
  </main>
</template>
