<script setup lang="ts">
import { computed } from 'vue'
import { ArrowRight, TriangleAlert } from '@lucide/vue'
import { credentialClient as api } from '@/api/client'
import AiNavigation from '@/components/ai/AiNavigation.vue'
import ReportStatus from '@/components/ai/ReportStatus.vue'
import { costSources, modelKey, number, price, providerLabel, share, usdBalance, useReport } from '@/components/ai/reports'
import { Button } from '@/components/ui/button'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const { data, loading, error, refresh } = useReport(
  () => null,
  (signal) => api.getAiOverview({}, { signal }),
)
const activity = computed(() => data.value?.activity)
const month = computed(() => data.value?.month)
const balance = computed(() => {
  if (data.value?.budget === undefined) return 'No budget set'
  const left = data.value.budget - BigInt(month.value?.inputTokens || 0) - BigInt(month.value?.outputTokens || 0)
  if (data.value.budget === 0n) return 'New requests blocked'
  return left < 0n ? `${number(-left)} tokens over budget` : `${number(left)} tokens remaining`
})
const resources = computed(() => [
  { name: 'Models', value: data.value?.models, to: '/ai/used-models?state=configured' },
  {
    name: 'Provider credentials in use',
    value: `${data.value?.usedCredentials} / ${data.value?.credentials}`,
    to: '/credentials',
  },
  { name: 'Flows with AI nodes', value: data.value?.flows, to: '/ai/used-models?state=configured' },
  { name: 'Active skills', value: data.value?.skills, to: '/ai/skills' },
  { name: 'MCP servers', value: data.value?.servers, to: '/ai/mcp-servers' },
  {
    name: 'Flow assistant',
    value: data.value?.assistantModel || 'Off',
    to: auth.administrator ? { name: 'flow-assistant' } : '/ai/used-models?state=assistant',
  },
])
</script>
<template>
  <section class="mx-auto max-w-6xl space-y-6 p-4 sm:p-6">
    <AiNavigation />
    <header class="flex items-center justify-between">
      <h1 class="text-2xl font-semibold">
        AI overview
      </h1>
      <Button
        variant="outline"
        :disabled="loading"
        @click="refresh"
      >
        Refresh
      </Button>
    </header>
    <ReportStatus
      :loading="loading"
      :error="error"
      :page="activity"
      @retry="refresh"
    />
    <template v-if="data">
      <div
        v-if="data.warnings || data.unresolved"
        class="space-y-2 border-l-4 border-destructive bg-muted/50 p-4 text-sm"
      >
        <h2 class="flex items-center gap-2 font-semibold">
          <TriangleAlert
            class="size-4"
            aria-hidden="true"
          /> Review model settings
        </h2>
        <RouterLink
          v-if="data.warnings"
          to="/ai/used-models?lifecycle=warning&state=configured"
          class="block underline underline-offset-4"
        >
          Deprecated or retired models: {{ data.warnings }}. Published flows affected: {{ data.affectedFlows }}.
        </RouterLink>
        <RouterLink
          v-if="data.unresolved"
          to="/ai/used-models?state=unresolved"
          class="block underline underline-offset-4"
        >Unresolved model configurations: {{ data.unresolved }}</RouterLink>
      </div>
      <div class="grid gap-8 lg:grid-cols-[1.7fr_1fr]">
        <div class="min-w-0 space-y-4">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <h2 class="text-lg font-semibold">
              This month (UTC)
            </h2>
            <RouterLink
              to="/ai/usage"
              class="inline-flex items-center gap-1 text-sm text-primary hover:underline"
            >View usage <ArrowRight class="size-4" /></RouterLink>
          </div>
          <dl class="grid grid-cols-2 gap-4 rounded-md border p-4 text-sm text-muted-foreground sm:grid-cols-4">
            <div
              v-for="item in [
                ['Requests', activity?.unavailable ? '—' : number(activity?.totals?.requests)],
                ['Input tokens', number(month?.inputTokens)],
                ['Output tokens', number(month?.outputTokens)],
                ['Known spend (USD)', price(month)],
              ]"
              :key="item[0]"
            >
              <dt>{{ item[0] }}</dt>
              <dd class="mt-1 text-base font-semibold wrap-anywhere text-foreground tabular-nums">
                {{ item[1] }}
              </dd>
            </div>
            <div class="col-span-full flex flex-wrap justify-between border-t pt-3">
              <dt>Cost source</dt>
              <dd class="wrap-anywhere text-foreground">
                {{ costSources(month).join(' · ') || '—' }}
              </dd>
            </div>
            <div class="col-span-full flex flex-wrap justify-between">
              <dt>Monthly spending limit</dt>
              <dd class="font-medium text-foreground">
                {{ usdBalance(data.usdLimitMicros, month) }}
              </dd>
            </div>
            <div class="col-span-full flex flex-wrap justify-between">
              <dt>Monthly token budget</dt>
              <dd class="font-medium text-foreground">
                {{ balance }}
              </dd>
            </div>
          </dl>
          <h2 class="pt-2 font-semibold">
            Top models by requests
          </h2>
          <p
            v-if="!activity?.rows.length"
            class="text-sm text-muted-foreground"
          >
            No detailed requests recorded this month.
          </p>
          <RouterLink
            v-for="row in activity?.rows"
            :key="modelKey(row)"
            :to="{ path: '/ai/usage', query: { provider: row.provider, model: row.model } }"
            class="group grid grid-cols-[1fr_auto_auto] items-center gap-x-4 gap-y-1 text-sm tabular-nums"
          >
            <span class="wrap-anywhere group-hover:underline">{{ row.model }} <span class="text-muted-foreground">{{ providerLabel(row.provider) }}</span></span>
            <strong>{{ number(row.totals?.requests) }}</strong>
            <span class="w-16 text-right text-muted-foreground">{{ share(row.totals, activity?.totals) }}</span>
            <span
              class="col-span-full h-1.5 overflow-hidden rounded bg-muted"
              aria-hidden="true"
            ><span
              class="block h-full bg-[var(--node-cat-ai)]"
              :style="{ width: share(row.totals, activity?.totals) }"
            /></span>
          </RouterLink>
        </div>
        <div class="min-w-0 space-y-2">
          <h2 class="text-lg font-semibold">
            Configured now
          </h2>
          <RouterLink
            v-for="item in resources"
            :key="item.name"
            :to="item.to"
            class="flex items-center justify-between gap-3 border-b py-3 text-sm hover:text-primary"
          >
            <span>{{ item.name }}</span><strong class="text-right wrap-anywhere tabular-nums">{{ item.value }}</strong>
          </RouterLink>
          <RouterLink
            v-if="!data.credentials && !data.skills && !data.servers"
            class="block pt-3 text-sm text-primary underline"
            to="/credentials"
          >Set up an AI provider credential</RouterLink>
        </div>
      </div>
    </template>
  </section>
</template>
