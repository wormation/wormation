<script setup lang="ts">
import { ArrowDown, ArrowUp, ArrowUpDown, Download } from '@lucide/vue'
import { computed, ref } from 'vue'

import { Button } from '@/components/ui/button'
import { compareValues } from '@/lib/dashboardStat'
import {
  downloadData,
  formatExactValue,
  NUMERIC_KINDS,
  resolveCategoryColor,
  type Panel,
  type QueryResult,
  type ResultColumn,
} from '@/lib/dashboards'

const props = defineProps<{
  panel: Panel
  result: QueryResult
  page?: number
  showExport?: boolean
  busy?: boolean
}>()

const emit = defineEmits<{
  'update:page': [page: number]
}>()

const sortCol = ref<number | null>(null)
const sortDir = ref<'asc' | 'desc'>('desc')

const currentPage = () => props.page ?? 0

function isNumericCol(col: ResultColumn): boolean {
  return col.role === 'measure' || NUMERIC_KINDS.has(col.kind)
}

function toggleSort(index: number) {
  if (sortCol.value === index) {
    if (sortDir.value === 'desc') sortDir.value = 'asc'
    else {
      sortCol.value = null
      sortDir.value = 'desc'
    }
  } else {
    sortCol.value = index
    sortDir.value = 'desc'
  }
}

const rowOrder = computed(() => {
  const rows = props.result.rows.map((_, i) => i)
  if (sortCol.value === null) return rows
  const idx = sortCol.value
  const col = props.result.columns[idx]
  const numeric = col ? isNumericCol(col) : false
  const dir = sortDir.value === 'asc' ? 1 : -1
  return rows.sort((a, b) => {
    const va = props.result.rows[a]?.[idx]
    const vb = props.result.rows[b]?.[idx]
    if (va == null) return vb == null ? 0 : 1
    if (vb == null) return -1
    const readings = props.result.kv
    if (col?.key === 'value' && readings) {
      const left = readings[a]?.kind ?? ''
      const right = readings[b]?.kind ?? ''
      if (left !== right) return left.localeCompare(right) * dir
      return compareValues(va, vb, left === 'number') * dir
    }
    return compareValues(va, vb, numeric) * dir
  })
})

const displayedRows = computed(() => rowOrder.value.map((i) => props.result.rows[i] ?? []))
const paginated = computed(() => props.result.has_more || currentPage() > 0)

function download(format: 'csv' | 'json') {
  if (props.busy) return
  const bounds = props.result.bucket_bounds
  downloadData(props.panel, {
    ...props.result,
    rows: displayedRows.value,
    kv: props.result.kv && rowOrder.value.flatMap(i => props.result.kv?.[i] ?? []),
    bucket_bounds: bounds && rowOrder.value.flatMap((i) => bounds[i] ?? []),
  }, currentPage(), format)
}
</script>

<template>
  <div class="flex h-full flex-col overflow-auto">
    <p
      v-if="result.kv?.[0] && panel.chart.kind !== 'table'"
      class="px-3 py-1 text-xs text-muted-foreground"
    >
      {{ result.kv[0].state.replaceAll('_', ' ') }} · {{ result.kv[0].kind }}
      <span v-if="result.kv[0].updated_at"> · Updated {{ result.kv[0].updated_at }}</span>
      <span v-if="result.kv[0].expires_at"> · Expires {{ result.kv[0].expires_at }}</span>
    </p>
    <div
      v-if="showExport"
      class="flex flex-wrap items-center gap-2 border-b bg-muted/30 px-3 py-1.5 text-xs text-muted-foreground"
    >
      <span class="mr-auto tabular-nums">
        {{ paginated ? `Export current page (${currentPage() + 1})` : 'Export data' }}
        · {{ displayedRows.length }} row{{ displayedRows.length === 1 ? '' : 's' }}
      </span>
      <Button
        v-for="format in (['json', 'csv'] as const)"
        :key="format"
        :disabled="busy"
        size="sm"
        variant="outline"
        class="h-7 gap-1.5 px-2 text-xs"
        @click="download(format)"
      >
        <Download class="size-3.5" /> {{ format.toUpperCase() }}
      </Button>
      <span
        v-if="result.notice || result.truncated"
        class="w-full"
      >{{ result.notice || 'Only the displayed results will be exported.' }}</span>
    </div>
    <div class="min-h-16 flex-1 overflow-auto">
      <table class="w-full border-collapse text-sm">
        <thead class="sticky top-0 z-10 bg-card shadow-[0_1px_0_0_var(--border)]">
          <tr class="text-left text-xs font-medium text-muted-foreground">
            <th
              v-for="(col, ci) in result.columns"
              :key="col.key"
              :aria-sort="sortCol === ci ? (sortDir === 'asc' ? 'ascending' : 'descending') : undefined"
              class="whitespace-nowrap px-3 py-2"
              :class="isNumericCol(col) ? 'text-right' : 'text-left'"
            >
              <button
                type="button"
                class="inline-flex items-center gap-1 transition-colors hover:text-foreground"
                :class="isNumericCol(col) ? 'flex-row-reverse' : ''"
                @click="toggleSort(ci)"
              >
                <span>{{ col.label }}</span>
                <ArrowUp
                  v-if="sortCol === ci && sortDir === 'asc'"
                  class="size-3 text-primary-text"
                />
                <ArrowDown
                  v-else-if="sortCol === ci && sortDir === 'desc'"
                  class="size-3 text-primary-text"
                />
                <ArrowUpDown
                  v-else
                  class="size-3 opacity-35"
                />
              </button>
            </th>
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="(row, ri) in displayedRows"
            :key="ri"
            class="border-b last:border-0 odd:bg-transparent even:bg-muted/15 hover:bg-muted/40"
          >
            <td
              v-for="(col, ci) in result.columns"
              :key="col.key"
              class="whitespace-nowrap px-3 py-1.5"
              :class="isNumericCol(col) ? 'text-right tabular-nums' : ''"
            >
              <span
                v-if="resolveCategoryColor(row[ci], col, result)"
                class="inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-xs"
              >
                <span
                  class="inline-block size-2 rounded-full"
                  :style="{ backgroundColor: resolveCategoryColor(row[ci], col, result) }"
                />
                {{ formatExactValue(row[ci], col, panel.display.unit, panel.display.decimals, result) }}
              </span>
              <span
                v-else-if="row[ci] === null || row[ci] === undefined"
                class="text-muted-foreground/60"
              >—</span>
              <span v-else-if="result.kv && row[ci] === '' && col.key === 'value'">Empty text</span>
              <span v-else-if="result.kv && col.key === 'state'">{{ String(row[ci]).replaceAll('_', ' ') }}</span>
              <span v-else>{{ formatExactValue(row[ci], col, panel.display.unit, panel.display.decimals, result) }}</span>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <div
      v-if="paginated"
      class="flex min-w-max items-center justify-between gap-2 border-t px-3 py-1.5 text-xs text-muted-foreground"
    >
      <span class="tabular-nums">Page {{ currentPage() + 1 }} · {{ result.total_rows.toLocaleString() }} total</span>
      <div class="flex gap-1">
        <Button
          size="sm"
          variant="outline"
          class="h-7 px-2"
          :disabled="busy || currentPage() <= 0"
          @click="emit('update:page', currentPage() - 1)"
        >
          Previous
        </Button>
        <Button
          size="sm"
          variant="outline"
          class="h-7 px-2"
          :disabled="busy || !result.has_more"
          @click="emit('update:page', currentPage() + 1)"
        >
          Next
        </Button>
      </div>
    </div>
  </div>
</template>
