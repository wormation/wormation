<script setup lang="ts">
import { ChevronRight } from '@lucide/vue'
import { credentialClient as api } from '@/api/client'
import AiNavigation from '@/components/ai/AiNavigation.vue'
import ModelReferences from '@/components/ai/ModelReferences.vue'
import ReportFilters from '@/components/ai/ReportFilters.vue'
import ReportStatus from '@/components/ai/ReportStatus.vue'
import {
  lastUse,
  modelKey,
  providerLabel,
  number,
  pageSize,
  price,
  share,
  tokens,
  costSources,
  useReport,
  useReportQuery,
} from '@/components/ai/reports'
import ItemPager from '@/components/ItemPager.vue'
import { Button } from '@/components/ui/button'
import type { AiReportRow } from '@/gen/wormation/v1/credential_pb'

const { query, text, change, usage } = useReportQuery()
const {
  data: page,
  loading,
  error,
  refresh,
} = useReport(
  () => query.value,
  async (signal) => (await api.listUsedModels({ query: query.value }, { signal })).page,
)
const expanded = (row: AiReportRow) => text('expanded') === modelKey(row)
function toggle(row: AiReportRow) {
  change({ expanded: expanded(row) ? undefined : modelKey(row), key: undefined, keys: undefined, nodes: undefined })
}
</script>
<template>
  <section class="mx-auto max-w-6xl space-y-5 p-4 sm:p-6">
    <AiNavigation />
    <header class="flex items-center justify-between">
      <h1 class="text-2xl font-semibold">
        Used Models
      </h1>
      <Button
        variant="outline"
        :disabled="loading"
        @click="refresh"
      >
        Refresh
      </Button>
    </header>
    <p class="text-sm text-muted-foreground">
      Expand a model to find credentials and flows. Flow counts reflect saved settings. Requests reflect the selected
      period.
    </p>
    <ReportFilters inventory />
    <ReportStatus
      :loading="loading"
      :error="error"
      :page="page"
      @retry="refresh"
    />
    <p v-if="page && !page.rows.length">
      {{ Object.keys($route.query).length ? 'No models match these filters.' : 'No AI models configured or used yet.' }}
    </p>
    <div
      v-else-if="page"
      class="divide-y border-y text-sm tabular-nums"
    >
      <div
        class="hidden grid-cols-[2.4fr_1.1fr_0.5fr_0.7fr_0.6fr_1.2fr] gap-3 py-3 text-right text-xs font-medium text-muted-foreground md:grid"
      >
        <span class="text-left">Model / provider</span><span class="text-left">Lifecycle</span><span>Flows</span><span>Requests</span><span>Share</span><span>Last used (UTC)</span>
      </div>
      <div
        v-for="row in page.rows"
        :key="modelKey(row)"
        class="py-3"
      >
        <div
          class="grid grid-cols-2 items-center gap-3 md:grid-cols-[2.4fr_1.1fr_0.5fr_0.7fr_0.6fr_1.2fr] md:text-right"
        >
          <button
            class="col-span-2 flex min-w-0 items-center gap-2 text-left hover:underline md:col-span-1"
            :aria-expanded="expanded(row)"
            @click="toggle(row)"
          >
            <ChevronRight
              class="size-4 shrink-0"
              :class="{ 'rotate-90': expanded(row) }"
              aria-hidden="true"
            />
            <span class="wrap-anywhere"><strong>{{ row.model }}</strong>
              <span class="block text-xs text-muted-foreground">{{ providerLabel(row.provider) }}{{ row.historyOnly ? ' · History only' : ''
              }}{{ row.unresolved ? ' · Unresolved' : '' }}</span>
            </span>
          </button>
          <span
            class="text-left"
            :class="row.notice ? 'font-medium text-destructive' : 'text-muted-foreground'"
          >{{
            row.notice?.status || 'Unknown'
          }}</span>
          <span>{{ row.flows }}<span class="md:hidden"> flows</span></span>
          <span>{{ page.unavailable ? '—' : number(row.totals?.requests) }}<span class="md:hidden"> requests</span></span>
          <span>{{ share(row.totals, page.totals) }}<span class="md:hidden"> share</span></span>
          <span class="col-span-2 text-muted-foreground md:col-span-1"><span class="md:hidden">Last used (UTC): </span>{{ lastUse(row.totals) }}</span>
        </div>
        <div
          v-if="expanded(row)"
          class="mt-3 space-y-3 rounded-md bg-muted/35 p-3"
        >
          <p
            v-if="row.notice"
            class="wrap-anywhere"
          >
            <a
              class="underline"
              :href="row.notice.url"
              target="_blank"
              rel="noopener noreferrer"
            >Provider notice</a>
            ({{ row.notice.announced }}): shutdown {{ row.notice.shutdown }}. Suggested replacement:
            {{ row.notice.replacement }}.
          </p>
          <div class="flex flex-wrap gap-3">
            <span v-if="!page.unavailable">{{ number(tokens(row.totals)) }} tokens · {{ price(row.totals) }}</span>
            <span v-if="!page.unavailable">{{ costSources(row.totals).join(' · ') }}</span>
            <RouterLink
              :to="usage(row)"
              class="text-primary hover:underline"
            >View usage</RouterLink>
          </div>
          <ModelReferences :model="row" />
        </div>
      </div>
    </div>
    <ItemPager
      v-if="page && page.count > pageSize"
      :first="query.offset"
      :rows="pageSize"
      :total="page.count"
      @update:first="
        change({ offset: String($event), expanded: undefined, key: undefined, keys: undefined, nodes: undefined })
      "
    />
  </section>
</template>
