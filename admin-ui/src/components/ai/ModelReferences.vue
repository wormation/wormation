<script setup lang="ts">
import { computed } from 'vue'
import { ChevronRight } from '@lucide/vue'
import type { AiReportRow } from '@/gen/wormation/v1/credential_pb'
import { credentialClient as api } from '@/api/client'
import ItemPager from '@/components/ItemPager.vue'
import ReportStatus from './ReportStatus.vue'
import { number, pageSize, sourceName, useReport, useReportQuery } from './reports'

const props = defineProps<{ model: AiReportRow; credential?: AiReportRow }>()
const { query, text, change, usage } = useReportQuery()
const cursor = computed(() => (props.credential ? 'nodes' : 'keys'))
const request = computed(() => ({
  ...query.value,
  provider: props.model.provider,
  model: props.model.model,
  groupBy: props.credential ? 'node' : 'credential',
  credentialId: props.credential?.credentialId ?? query.value.credentialId,
  offset: Math.min(2147483647, Math.max(0, Math.trunc(Number(text(cursor.value))) || 0)),
}))
const {
  data: page,
  loading,
  error,
  refresh,
} = useReport(
  () => request.value,
  async (signal) => (await api.listAiModelReferences({ query: request.value }, { signal })).page,
)
const key = (row: AiReportRow) => row.credentialId || 'missing'
const expanded = (row: AiReportRow) => text('key') === key(row)
</script>
<template>
  <div class="space-y-2 border-l-2 border-primary/30 pl-3 text-sm">
    <ReportStatus
      :loading="loading"
      :error="error"
      @retry="refresh"
    />
    <p
      v-if="page && !page.rows.length"
      class="text-muted-foreground"
    >
      No matching references.
    </p>
    <div
      v-for="(row, index) in page?.rows"
      :key="index"
      class="space-y-2"
    >
      <template v-if="!credential">
        <div class="flex flex-wrap items-center gap-3 py-1">
          <button
            class="flex min-w-0 items-center gap-1 text-left font-medium hover:underline"
            :aria-expanded="expanded(row)"
            @click="change({ key: expanded(row) ? undefined : key(row), nodes: undefined })"
          >
            <ChevronRight
              class="size-4 shrink-0"
              :class="{ 'rotate-90': expanded(row) }"
              aria-hidden="true"
            />
            <span class="wrap-anywhere">{{ row.credentialName || 'Missing credential' }}
              <span class="text-muted-foreground">{{ row.credentialType }} {{ row.credentialId.slice(0, 8) }}</span></span>
          </button>
          <span>{{ row.flows }} {{ row.flows === 1 ? 'flow' : 'flows' }} ·
            {{ page?.unavailable ? '—' : number(row.totals?.requests) }}
            {{ row.totals?.requests === 1n ? 'request' : 'requests' }}</span>
          <RouterLink
            v-if="row.credentialId"
            class="text-primary hover:underline"
            :to="usage(row)"
          >View usage</RouterLink>
        </div>
        <ModelReferences
          v-if="expanded(row)"
          :model="model"
          :credential="row"
        />
      </template>
      <div
        v-else
        class="flex flex-wrap items-center justify-between gap-2 border-b py-2"
      >
        <div class="min-w-0 flex-1 basis-64 wrap-anywhere">
          <strong>{{ row.flowName || sourceName(row.source) }}</strong>
          <span v-if="row.nodeId"> › {{ row.nodeName || row.nodeId }}</span>
          <div class="text-xs text-muted-foreground">
            {{ row.package }}
            <template v-if="row.historyOnly">
              History only
            </template>
            <template v-else-if="row.draft">
              {{
                row.published ? `Draft and published v${row.published}` : 'Draft only'
              }}
            </template>
            <template v-else-if="row.published">
              Published v{{ row.published }}{{ row.package ? '' : ' · changed in draft' }}
            </template>
            <template v-if="row.origin">
              · {{ row.origin }}
            </template>
            <template v-if="row.disabled">
              · Disabled node
            </template>
            <template v-if="row.inactive">
              · Inactive
            </template>
            <template v-if="row.archived">
              · Archived
            </template>
          </div>
        </div>
        <span v-if="row.totals?.requests">{{ number(row.totals.requests) }} {{ row.totals.requests === 1n ? 'request' : 'requests' }}</span>
        <RouterLink
          v-if="row.flowId"
          class="text-primary hover:underline"
          :to="{ name: 'flow', params: { id: row.flowId }, query: row.draft ? { focusNode: row.nodeId } : {} }"
        >
          {{ row.draft ? 'Open node' : 'Open flow' }}
        </RouterLink>
      </div>
    </div>
    <ItemPager
      v-if="page && page.count > pageSize"
      :first="request.offset"
      :rows="pageSize"
      :total="page.count"
      @update:first="change({ [cursor]: String($event), ...(!credential ? { key: undefined, nodes: undefined } : {}) })"
    />
  </div>
</template>
