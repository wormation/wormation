<script setup lang="ts">
import { computed } from 'vue'
import { credentialClient as api } from '@/api/client'
import ItemPager from '@/components/ItemPager.vue'
import { Button } from '@/components/ui/button'
import {
  averageCost,
  costSources,
  dollars,
  lastUse,
  modelKey,
  providerLabel,
  number,
  pageSize,
  price,
  pricingCoverage,
  share,
  sourceName,
  tokens,
  useReport,
  useReportQuery,
} from './reports'
import ReportFilters from './ReportFilters.vue'
import ReportStatus from './ReportStatus.vue'

const props = defineProps<{ revision: number }>()
const { query, text, period, change } = useReportQuery()
const groups = [
  { id: 'model', name: 'Model' },
  { id: 'credential', name: 'Credential' },
  { id: 'flow', name: 'Flow' },
  { id: 'source', name: 'Source' },
]
const group = computed(() => groups.find((g) => g.id === text('group')) ?? groups[0])
const { data, loading, error, refresh } = useReport(
  () => [props.revision, query.value, group.value.id],
  async (signal) => {
    const [detail, daily] = await Promise.all([
      api.getAiUsageDetails({ query: { ...query.value, groupBy: group.value.id } }, { signal }),
      api.getAiUsageDetails({ query: { ...query.value, groupBy: 'day', offset: 0, limit: 93 } }, { signal }),
    ])
    return { page: detail.page, days: daily.page?.rows ?? [] }
  },
)
const page = computed(() => data.value?.page)
const totals = computed(() => page.value?.totals)
const days = computed(() => {
  const byDay = new Map(data.value?.days.map((d) => [d.day, d.totals]))
  const now = new Date().toISOString().slice(0, 10)
  const from = Date.parse(period.value.start || `${now.slice(0, 7)}-01`)
  const end = Date.parse(period.value.end || now)
  const entries = []
  for (let n = from; n <= end && entries.length < 93; n += 86400000) {
    const date = new Date(n).toISOString().slice(0, 10)
    const row = byDay.get(date)
    const unknown = !row && page.value?.partial
    entries.push({ date, row, unknown, calls: Number(row?.requests ?? 0n), tokens: Number(tokens(row)), spend: BigInt(row?.costMicros || 0) })
  }
  return entries
})
const maxCalls = computed(() => Math.max(0, ...days.value.map((d) => d.calls)))
const maxTokens = computed(() => Math.max(0, ...days.value.map((d) => d.tokens)))
const maxSpend = computed(() => days.value.reduce((peak, d) => d.spend > peak ? d.spend : peak, 0n))
</script>
<template>
  <div class="space-y-4">
    <h2 class="text-lg font-semibold">
      Usage details
    </h2>
    <ReportFilters />
    <ReportStatus
      :loading="loading"
      :error="error"
      :page="page"
      @retry="refresh"
    />
    <template v-if="page && !page.unavailable">
      <p
        v-if="!page.count"
        class="text-sm text-muted-foreground"
      >
        {{
          Object.keys($route.query).length
            ? 'No recorded requests match these filters.'
            : 'No detailed requests recorded this month.'
        }}
      </p>
      <template v-else>
        <div
          v-if="totals"
          class="flex flex-wrap items-start justify-between gap-4 text-sm tabular-nums"
        >
          <div>
            <h3 class="text-muted-foreground">
              Known spend (USD)
            </h3>
            <strong class="text-xl wrap-anywhere">{{ price(totals) }}</strong>
            <p class="wrap-anywhere">
              {{ costSources(totals).join(' · ') }}
            </p>
          </div>
          <div>
            <h3 class="text-muted-foreground">
              Price coverage
            </h3>
            <strong>{{ pricingCoverage(totals) }}</strong>
            <p>{{ number(totals.priced) }} priced · {{ number(totals.requests - totals.priced) }} unpriced</p>
          </div>
          <div>
            <h3 class="text-muted-foreground">
              Average per priced request
            </h3>
            <strong class="wrap-anywhere">{{ averageCost(totals) }}</strong>
            <p>{{ number(totals.requests) }} requests · {{ number(tokens(totals)) }} tokens</p>
          </div>
        </div>
        <figure
          aria-label="Daily requests, tokens and spending in UTC"
          class="rounded-md border p-3 text-xs"
        >
          <figcaption class="flex flex-wrap gap-x-4">
            <span><span class="inline-block size-2 bg-[var(--node-cat-ai)]" /> Requests · peak
              {{ maxCalls.toLocaleString() }}</span>
            <span><span class="inline-block size-2 bg-primary" /> Tokens · peak {{ maxTokens.toLocaleString() }}</span>
          </figcaption>
          <div
            class="mt-4 flex h-28 items-end justify-around gap-px border-b bg-linear-to-t from-muted/40 to-transparent"
            aria-hidden="true"
          >
            <div
              v-for="d in days"
              :key="d.date"
              :title="d.unknown ? `${d.date}: incomplete coverage` : `${d.date}: ${d.calls} requests, ${d.tokens} tokens`"
              class="flex h-full max-w-12 flex-1 items-end gap-px"
            >
              <span
                class="flex-1 bg-[var(--node-cat-ai)]"
                :style="{ height: `${(100 * d.calls) / (maxCalls || 1)}%` }"
              />
              <span
                class="flex-1 bg-primary"
                :style="{ height: `${(100 * d.tokens) / (maxTokens || 1)}%` }"
              />
            </div>
          </div>
          <div class="mt-3 flex flex-wrap gap-4">
            <span><span class="inline-block size-2 bg-[var(--chart-1)]" /> Known spend · peak {{ totals?.priced ? dollars(maxSpend) : 'Unknown' }}</span>
            <span v-if="days.some(d => d.unknown || (d.calls && !d.row?.priced))">
              <span class="inline-block size-2 bg-muted" /> Incomplete or unpriced
            </span>
          </div>
          <div
            class="mt-2 flex h-16 items-end justify-around gap-px border-b"
            aria-hidden="true"
          >
            <span
              v-for="d in days"
              :key="d.date"
              class="max-w-12 flex-1"
              :class="d.unknown || (d.calls && !d.row?.priced) ? 'h-full bg-muted' : 'bg-[var(--chart-1)]'"
              :style="d.row?.priced ? {height: `${Number(10000n * d.spend / (maxSpend || 1n)) / 100}%`} : undefined"
              :title="`${d.date}: ${d.unknown ? 'Incomplete coverage' : price(d.row)}`"
            />
          </div>
          <div class="mt-1 flex justify-between text-muted-foreground">
            <span>{{ days[0]?.date }}</span><span>{{ days.at(-1)?.date }}</span>
          </div>
          <details class="mt-2 overflow-x-auto">
            <summary class="cursor-pointer">
              Daily values (UTC)
            </summary>
            <table class="w-full text-right whitespace-nowrap tabular-nums">
              <thead>
                <tr>
                  <th class="text-left">
                    Date
                  </th>
                  <th>Requests</th>
                  <th>Input</th>
                  <th>Output</th>
                  <th>Tokens</th>
                  <th>Known spend (USD)</th>
                  <th>Cost source</th>
                </tr>
              </thead>
              <tbody>
                <tr
                  v-for="d in days"
                  :key="d.date"
                  class="border-t"
                >
                  <th class="py-1 text-left">
                    {{ d.date }}
                  </th>
                  <td
                    v-if="d.unknown"
                    colspan="6"
                  >
                    Incomplete coverage
                  </td>
                  <template v-else>
                    <td>{{ number(d.row?.requests) }}</td>
                    <td>{{ number(d.row?.inputTokens) }}</td>
                    <td>{{ number(d.row?.outputTokens) }}</td>
                    <td>{{ number(tokens(d.row)) }}</td>
                    <td>{{ price(d.row) }}</td>
                    <td>{{ costSources(d.row).join(' · ') || '—' }}</td>
                  </template>
                </tr>
              </tbody>
            </table>
          </details>
        </figure>
        <div
          class="flex flex-wrap gap-2"
          role="group"
          aria-label="Group usage by"
        >
          <Button
            v-for="g in groups"
            :key="g.id"
            size="sm"
            :variant="g.id === group.id ? 'default' : 'outline'"
            :aria-pressed="g.id === group.id"
            @click="change({ group: g.id, offset: undefined })"
          >
            {{ g.name }}
          </Button>
        </div>
        <div class="overflow-x-auto">
          <table class="w-full text-right text-sm whitespace-nowrap tabular-nums">
            <thead>
              <tr class="border-b text-muted-foreground">
                <th class="text-left">
                  {{ group.name }}
                </th>
                <th>Requests</th>
                <th>Share</th>
                <th>Input</th>
                <th>Output</th>
                <th>Total tokens</th>
                <th>Known spend (USD)</th>
                <th>Priced</th>
                <th>Last used (UTC)</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="(row, i) in page.rows"
                :key="i"
                class="border-b"
              >
                <th class="min-w-36 text-left font-medium whitespace-normal wrap-anywhere">
                  <RouterLink
                    v-if="row.model"
                    class="text-primary hover:underline"
                    :to="{
                      path: '/ai/used-models',
                      query: { ...period, provider: row.provider, model: row.model, expanded: modelKey(row) },
                    }"
                  >{{ row.model }} · {{ providerLabel(row.provider) }}</RouterLink>
                  <RouterLink
                    v-else-if="row.flowId"
                    class="text-primary hover:underline"
                    :to="{ name: 'flow', params: { id: row.flowId } }"
                  >{{ row.flowName }}{{ row.archived ? ' · Archived' : '' }}</RouterLink>
                  <RouterLink
                    v-else-if="row.credentialId"
                    class="text-primary hover:underline"
                    :to="{ path: '/ai/used-models', query: { ...period, credential: row.credentialId } }"
                  >{{ row.credentialName }} · {{ row.credentialId.slice(0, 8) }}</RouterLink>
                  <template v-else>
                    {{ row.flowName || sourceName(row.source) }}
                  </template>
                </th>
                <td>{{ number(row.totals?.requests) }}</td>
                <td>{{ share(row.totals, totals) }}</td>
                <td>{{ number(row.totals?.inputTokens) }}</td>
                <td>{{ number(row.totals?.outputTokens) }}</td>
                <td>{{ number(tokens(row.totals)) }}</td>
                <td>
                  {{ price(row.totals) }}
                  <span
                    v-for="part in costSources(row.totals)"
                    :key="part"
                    class="block text-xs text-muted-foreground"
                  >{{ part }}</span>
                </td>
                <td>{{ number(row.totals?.priced) }}</td>
                <td>{{ lastUse(row.totals) }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <ItemPager
          v-if="page.count > pageSize"
          :first="query.offset"
          :rows="pageSize"
          :total="page.count"
          @update:first="change({ offset: String($event) })"
        />
      </template>
    </template>
  </div>
</template>
<style scoped>
th,
td {
  padding: 0.5rem 0.375rem;
}
</style>
