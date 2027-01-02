<script setup lang="ts">
import { BarChart, FunnelChart, GaugeChart, LineChart, ParallelChart, PieChart, RadarChart, TreeChart, TreemapChart } from 'echarts/charts'
import { DataZoomComponent, GridComponent, LegendComponent, ParallelComponent, RadarComponent, TooltipComponent } from 'echarts/components'
import * as echarts from 'echarts/core'
import { SVGRenderer } from 'echarts/renderers'
import { AlertTriangle, ScanLine } from '@lucide/vue'
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'

import { Button } from '@/components/ui/button'
import {
  chartThemeTokens,
  formatCompactAxis,
  formatExactValue,
  isAdditiveSumResult,
  resolveCategoryColor,
  resolveCategoryLabel,
  selectableBuckets,
  type Panel,
  type QueryResult,
  type TimeRange,
} from '@/lib/dashboards'

import { groupedChartOption, plotWarning } from './groupedCharts'
import { presentStat } from '@/lib/dashboardStat'

echarts.use([
  BarChart, LineChart, PieChart, GaugeChart, FunnelChart, TreeChart, TreemapChart,
  ParallelChart, ParallelComponent, RadarChart, RadarComponent,
  GridComponent, LegendComponent, TooltipComponent, DataZoomComponent, SVGRenderer,
])

const props = defineProps<{
  panel: Panel
  result: QueryResult
  allowZoom?: boolean
}>()
const emit = defineEmits<{ zoom: [range: TimeRange] }>()
const now = ref(Date.now())
const stat = computed(() => presentStat(props.panel, props.result, now.value))
const colors = { green: 'bg-success', orange: 'bg-warning', red: 'bg-destructive', grey: 'bg-muted-foreground' }
watch(() => props.panel.display.stat, (options, _, cleanup) => {
  if (!options?.stale_seconds && options?.date_format !== 'relative') return
  const tick = () => { if (!document.hidden) now.value = Date.now() }
  tick()
  const timer = setInterval(tick, 1000)
  document.addEventListener('visibilitychange', tick)
  cleanup(() => {
    clearInterval(timer)
    document.removeEventListener('visibilitychange', tick)
  })
}, { immediate: true })
const bounds = computed(() => props.allowZoom ? selectableBuckets(props.result) : [])
const selecting = ref(false)
const first = ref(0)
const last = ref(0)
const anchor = ref<number>()
const horizontal = computed(() => props.panel.chart.kind === 'bar' && props.panel.chart.horizontal)
const selectionStyle = ref<Record<string, string>>()
function updateHighlight() {
  if (!chart || !selecting.value) return
  const axis = horizontal.value ? { yAxisIndex: 0 } : { xAxisIndex: 0 }
  const a = chart.convertToPixel(axis, first.value)
  const b = chart.convertToPixel(axis, last.value)
  const step = bounds.value.length > 1
    ? Math.abs(chart.convertToPixel(axis, 1) - chart.convertToPixel(axis, 0))
    : 16
  const start = `${Math.min(a, b) - step / 2}px`
  const length = `${Math.abs(a - b) + step}px`
  selectionStyle.value = horizontal.value
    ? { top: start, height: length, left: '0', right: '0' }
    : { left: start, width: length, top: '0', bottom: '0' }
}
watch([first, last, selecting], updateHighlight, { flush: 'post' })
const labels = computed(() => {
  const format = new Intl.DateTimeFormat('en-GB', {
    timeZone: props.result.time_zone, day: '2-digit', month: 'short', year: 'numeric',
    hour: '2-digit', minute: '2-digit', second: '2-digit', timeZoneName: 'shortOffset',
  })
  return bounds.value.map(({ start, end }) => ({ start: format.format(Date.parse(start)), end: format.format(Date.parse(end)) }))
})

function applyZoom() {
  const start = bounds.value[first.value]?.start
  const end = bounds.value[last.value]?.end
  if (!start || !end || first.value > last.value) return
  selecting.value = false
  emit('zoom', { kind: 'custom', start, end })
}

function selectBucket(event: PointerEvent) {
  if (!chart || !container.value || !selecting.value) return
  if (event.type === 'pointermove' && anchor.value === undefined) return
  const rect = container.value.getBoundingClientRect()
  if (event.type === 'pointerdown' && !chart.containPixel({ gridIndex: 0 }, [event.clientX - rect.left, event.clientY - rect.top])) return
  const pixel = horizontal.value ? event.clientY - rect.top : event.clientX - rect.left
  const index = chart.convertFromPixel(horizontal.value ? { yAxisIndex: 0 } : { xAxisIndex: 0 }, pixel)
  if (!Number.isInteger(index) || !bounds.value[index]) return
  if (event.type === 'pointerdown') {
    container.value.setPointerCapture(event.pointerId)
    anchor.value = index
  }
  first.value = Math.min(anchor.value ?? index, index)
  last.value = Math.max(anchor.value ?? index, index)
}

watch(bounds, () => {
  selecting.value = false
  anchor.value = undefined
  first.value = last.value = 0
})

const container = ref<HTMLDivElement>()
const plotBody = ref<HTMLDivElement>()
let chart: echarts.ECharts | undefined
let resizeObserver: ResizeObserver | undefined
let themeObserver: MutationObserver | undefined

const warning = computed(() =>
  props.result.kv?.[0]?.state === 'null' ? 'No value'
    : props.result.kv?.[0]?.state === 'type_mismatch' ? 'Gauge requires a numeric value. Check the key and property.'
    : props.result.kv?.[0]?.state === 'property_missing' ? 'Property missing'
    : props.panel.chart.kind === 'pie'
  && props.result.rows.some((r) => {
    const val = Number(r[1])
    return Number.isFinite(val) && val < 0
  }) ? 'Negative values cannot be shown as a pie' : plotWarning(props.panel, props.result),
)

function buildOption(compact: boolean): echarts.EChartsCoreOption {
  const theme = chartThemeTokens()
  const { panel, result } = props
  const grouped = groupedChartOption(panel, result, theme, compact)
  if (grouped) return grouped
  const dimCol = result.columns[0]
  const seriesCols = result.columns.slice(1)
  const categories = result.rows.map((r) => resolveCategoryLabel(r[0], dimCol, result))
  const rawCategories = result.rows.map((r) => r[0])
  const unit = panel.display.unit
  const decimals = panel.display.decimals

  const baseTooltip = {
    backgroundColor: theme.popover,
    borderColor: theme.border,
    borderWidth: 1,
    padding: [8, 12],
    textStyle: { color: theme.text, fontSize: 12 },
    extraCssText: 'border-radius: 8px; box-shadow: 0 8px 24px rgba(0,0,0,0.16);',
  }

  if (panel.chart.kind === 'pie') {
    const measCol = seriesCols[0]
    const totalLabel = panel.chart.donut ? isAdditiveSumResult(panel, result) : undefined
    const data = result.rows.map((r, i) => {
      const exact = formatExactValue(r[1], measCol, unit, decimals, result)
      const color = resolveCategoryColor(rawCategories[i], dimCol, result)
      return {
        name: categories[i],
        value: Number(r[1] ?? 0),
        exact,
        ...(color ? { itemStyle: { color } } : {}),
      }
    })
    return {
      color: theme.palette,
      tooltip: {
        ...baseTooltip,
        trigger: 'item',
        formatter: (params: { name?: string; data?: { exact?: string }; percent?: number; marker?: string }) =>
          `<div style="font-weight:600;margin-bottom:2px">${params.marker ?? ''}${escapeHtml(params.name ?? '')}</div>`
          + `<div style="font-variant-numeric:tabular-nums">${escapeHtml(params.data?.exact ?? '')} <span style="opacity:0.7">(${params.percent ?? 0}%)</span></div>`,
      },
      legend: !compact && panel.display.show_legend
        ? { bottom: 0, textStyle: { color: theme.muted, fontSize: 11 }, type: 'scroll', selectedMode: true, icon: 'circle', itemWidth: 8, itemHeight: 8 }
        : { show: false },
      graphic: !compact && totalLabel
        ? [{
            type: 'text',
            left: 'center',
            top: panel.display.show_legend ? '41%' : '46%',
            style: {
              text: unit ? `${totalLabel}\n${unit}` : totalLabel,
              fill: theme.text,
              fontSize: 15,
              fontWeight: 600,
              textAlign: 'center',
            },
          }]
        : undefined,
      series: [{
        type: 'pie',
        radius: panel.chart.donut ? ['50%', '76%'] : '74%',
        center: ['50%', !compact && panel.display.show_legend ? '44%' : '50%'],
        padAngle: panel.chart.donut ? 1.5 : 0,
        itemStyle: { borderRadius: panel.chart.donut ? 4 : 2 },
        label: {
          show: !compact,
          color: theme.text,
          fontSize: 11,
          formatter: (p: { name?: string; percent?: number }) => `${p.name ?? ''} (${p.percent ?? 0}%)`,
        },
        emphasis: {
          scale: true,
          scaleSize: 4,
        },
        data,
      }],
    }
  }

  const isBar = panel.chart.kind === 'bar'
  const isHorizontal = panel.chart.kind === 'bar' && panel.chart.horizontal
  const isStacked = panel.chart.kind === 'bar' && panel.chart.mode === 'stacked'
  const showPoints = 'show_points' in panel.chart && panel.chart.show_points
  const connectGaps = 'connect_gaps' in panel.chart && panel.chart.connect_gaps
  const isArea = panel.chart.kind === 'area'
  const useZoom = !compact && !isHorizontal && categories.length > 48

  const series = seriesCols.map((col, si) => {
    const meta = result.series?.[si]
    const seriesColor = meta?.color || theme.palette[si % theme.palette.length]
    const points = result.rows.map((r, ri) => {
      const raw = r[1 + si]
      const exact = formatExactValue(raw, col, unit, decimals, result)
      const num = raw === null || raw === undefined ? null : Number(raw)
      const singleColor = isBar && seriesCols.length === 1
        ? resolveCategoryColor(rawCategories[ri], dimCol, result)
        : undefined
      return {
        value: num !== null && Number.isFinite(num) ? num : null,
        exact,
        ...(singleColor ? { itemStyle: { color: singleColor } } : {}),
      }
    })
    return {
      name: meta?.label ?? col.label,
      type: isBar ? 'bar' : 'line',
      ...(isStacked ? { stack: 'total' } : {}),
      ...(meta?.color ? { itemStyle: { color: meta.color } } : {}),
      ...(isBar
        ? {
            barMaxWidth: 36,
            itemStyle: {
              ...(meta?.color ? { color: meta.color } : {}),
              borderRadius: isStacked ? [0, 0, 0, 0] : (isHorizontal ? [0, 4, 4, 0] : [4, 4, 0, 0]),
            },
          }
        : {
            smooth: isArea ? false : 0.2,
            symbolSize: showPoints ? 6 : 0,
            lineStyle: { width: 2.2 },
            areaStyle: isArea ? { origin: 0, opacity: 0.26 } : seriesCols.length <= 2
              ? {
                  color: new echarts.graphic.LinearGradient(0, 0, 0, 1, [
                    { offset: 0, color: withAlpha(seriesColor, 0.24) },
                    { offset: 1, color: withAlpha(seriesColor, 0.01) },
                  ]),
                }
              : undefined,
          }),
      showSymbol: showPoints,
      connectNulls: connectGaps,
      emphasis: { focus: 'series' },
      data: points,
    }
  })

  const categoryAxis = {
    show: !compact,
    type: 'category',
    data: categories,
    name: isHorizontal ? panel.display.y_axis_label : panel.display.x_axis_label,
    nameLocation: 'middle',
    nameGap: isHorizontal ? 72 : 28,
    nameTextStyle: { color: theme.muted, fontSize: 11 },
    axisTick: { alignWithLabel: true, lineStyle: { color: theme.border } },
    axisLabel: {
      color: theme.muted,
      fontSize: 11,
      width: isHorizontal ? 120 : 96,
      overflow: 'truncate',
      ellipsis: '…',
    },
    axisLine: { lineStyle: { color: theme.border } },
  }
  const valueAxis = {
    show: !compact,
    type: 'value',
    name: isHorizontal ? panel.display.x_axis_label : panel.display.y_axis_label,
    nameTextStyle: { color: theme.muted, fontSize: 11 },
    axisLabel: {
      color: theme.muted,
      fontSize: 11,
      formatter: (v: number) => formatCompactAxis(v, unit),
    },
    splitLine: { lineStyle: { color: theme.border, type: 'dashed', opacity: 0.7 } },
  }

  const bottomPad = 14
    + (panel.display.show_legend && seriesCols.length > 1 ? 26 : 0)
    + (panel.display.x_axis_label ? 18 : 0)
    + (useZoom ? 28 : 0)

  return {
    color: theme.palette,
    animationDuration: 220,
    tooltip: {
      ...baseTooltip,
      trigger: 'axis',
      axisPointer: {
        type: isBar ? 'shadow' : 'line',
        lineStyle: { color: theme.muted, type: 'dashed' },
      },
      formatter: (params: { axisValueLabel?: string; marker?: string; seriesName?: string; data?: { exact?: string } }[]) => {
        if (!Array.isArray(params) || !params.length) return ''
        const lines = [`<div style="font-weight:600;margin-bottom:4px">${escapeHtml(params[0]?.axisValueLabel ?? '')}</div>`]
        for (const p of params) {
          lines.push(`<div style="display:flex;align-items:center;justify-content:space-between;gap:14px"><span>${p.marker ?? ''}${escapeHtml(p.seriesName ?? '')}</span><strong style="font-variant-numeric:tabular-nums">${escapeHtml(p.data?.exact ?? '—')}</strong></div>`)
        }
        return lines.join('')
      },
    },
    legend: !compact && panel.display.show_legend && seriesCols.length > 1
      ? { bottom: useZoom ? 28 : 0, textStyle: { color: theme.muted, fontSize: 11 }, type: 'scroll', selectedMode: true, icon: 'circle', itemWidth: 8, itemHeight: 8 }
      : { show: false },
    dataZoom: useZoom
      ? [{ type: 'slider', height: 18, bottom: 4, borderColor: theme.border, textStyle: { color: theme.muted, fontSize: 10 } }]
      : undefined,
    grid: compact ? { top: 4, right: 4, bottom: 4, left: 4 } : {
      top: panel.display.y_axis_label && !isHorizontal ? 30 : 14,
      right: 16,
      bottom: bottomPad,
      left: 14,
      containLabel: true,
    },
    xAxis: isHorizontal ? valueAxis : categoryAxis,
    yAxis: isHorizontal ? categoryAxis : valueAxis,
    series,
  }
}

function withAlpha(color: string | undefined, alpha: number): string {
  if (!color) return `rgba(59, 130, 246, ${alpha})`
  if (color.startsWith('oklch(') && color.endsWith(')') && !color.includes('/')) {
    return `${color.slice(0, -1)} / ${alpha})`
  }
  if (color.startsWith('#') && color.length === 7) {
    const r = Number.parseInt(color.slice(1, 3), 16)
    const g = Number.parseInt(color.slice(3, 5), 16)
    const b = Number.parseInt(color.slice(5, 7), 16)
    return `rgba(${r}, ${g}, ${b}, ${alpha})`
  }
  return color
}

function escapeHtml(text: string): string {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;')
}

const compactPlot = ref(false)
function isCompactPlot() {
  const body = plotBody.value
  return !!body && (body.clientWidth < 200 || body.clientHeight < 120)
}
function render() {
  if (!container.value || warning.value) return
  if (!chart) {
    chart = echarts.init(container.value, undefined, { renderer: 'svg' })
    chart.on('datazoom', updateHighlight)
  }
  compactPlot.value = isCompactPlot()
  chart.setOption(buildOption(compactPlot.value), { notMerge: true })
}

watch(container, (el) => {
  resizeObserver?.disconnect()
  chart?.dispose()
  chart = undefined
  if (!el) return
  render()
  if (typeof ResizeObserver !== 'undefined') {
    resizeObserver = new ResizeObserver(() => {
      chart?.resize()
      if (isCompactPlot() !== compactPlot.value) render()
      updateHighlight()
    })
    resizeObserver.observe(el)
    if (plotBody.value) resizeObserver.observe(plotBody.value)
  }
}, { flush: 'post' })

onMounted(() => {
  if (typeof MutationObserver !== 'undefined') {
    themeObserver = new MutationObserver(() => render())
    themeObserver.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['class', 'data-scheme'],
    })
  }
})

watch(() => [props.panel, props.result], () => render(), { deep: true })

onBeforeUnmount(() => {
  resizeObserver?.disconnect()
  themeObserver?.disconnect()
  chart?.dispose()
  chart = undefined
})
</script>

<template>
  <dl
    v-if="panel.chart.kind === 'stat'"
    class="flex h-full flex-col items-center justify-center-safe gap-2 overflow-auto px-3 text-center text-card-foreground"
  >
    <dt
      class="max-w-full break-all text-sm text-muted-foreground"
      :title="result.columns[0]?.label"
    >
      {{ result.columns[0]?.label }}
    </dt>
    <dd
      v-if="stat.json"
      class="max-w-full text-left font-mono text-sm break-all whitespace-pre-wrap"
    >
      {{ stat.label }}
    </dd>
    <dd
      v-else
      class="stat-reading max-w-full text-4xl font-semibold break-all tabular-nums"
    >
      <span
        v-if="stat.color"
        aria-hidden="true"
        class="mr-2 inline-block size-3 rounded-full ring-1 ring-foreground/30"
        :class="colors[stat.color]"
      />
      {{ stat.label }}
    </dd>
    <dd
      v-if="stat.detail"
      class="max-w-full break-words text-sm"
    >
      {{ stat.detail }}
    </dd>
    <dd
      v-if="stat.stale"
      class="text-sm font-semibold"
    >
      Stale
    </dd>
  </dl>
  <div
    v-else-if="warning"
    class="flex h-full flex-col items-center justify-center-safe gap-2 overflow-auto text-center"
  >
    <AlertTriangle class="size-5 text-warning" />
    <p class="text-sm font-medium">
      {{ warning }}
    </p>
    <p
      v-if="result.kv"
      class="max-w-full break-all text-xs text-muted-foreground"
    >
      {{ result.columns[0]?.label }}
    </p>
    <p
      v-else-if="warning !== 'No data'"
      class="max-w-xs text-xs text-muted-foreground"
    >
      Switch this panel to a Bar chart or Table, or open View data to inspect exact values.
    </p>
  </div>
  <div
    v-else
    ref="plotBody"
    class="flex h-full flex-col overflow-auto"
  >
    <div
      class="plot relative w-full flex-1 overflow-hidden"
      :style="panel.chart.kind === 'tree' || panel.chart.kind === 'funnel'
        ? { '--plot-height': `${result.rows.length * 22 + 32}px` }
        : undefined"
    >
      <div
        ref="container"
        class="h-full w-full"
        :class="{ 'touch-none cursor-crosshair select-none': selecting }"
        role="img"
        :aria-label="`${panel.title} chart. Use View data for the exact table.`"
        @pointerdown="selectBucket"
        @pointermove="selectBucket"
        @lostpointercapture="anchor = undefined"
      />
      <div
        v-if="selecting && selectionStyle"
        aria-hidden="true"
        class="pointer-events-none absolute border-primary bg-primary/10"
        :class="horizontal ? 'border-y' : 'border-x'"
        :style="selectionStyle"
      />
    </div>
    <div
      v-if="bounds.length && !compactPlot"
      class="flex flex-wrap items-center justify-end gap-1 text-xs"
      @keydown.esc.stop="selecting = false"
    >
      <Button
        v-if="!selecting"
        size="sm"
        variant="ghost"
        class="h-7 text-xs"
        @click="selecting = true"
      >
        <ScanLine class="size-3.5" /> Select time range
      </Button>
      <template v-else>
        <span class="w-full text-muted-foreground">Drag across the chart or choose buckets · {{ result.time_zone }}</span>
        <select
          v-model.number="first"
          aria-label="First bucket"
          class="min-w-0 flex-1 rounded border bg-background p-1"
          @change="last = Math.max(first, last)"
        >
          <option
            v-for="(label, i) in labels"
            :key="i"
            :value="i"
          >
            {{ label.start }}
          </option>
        </select>
        <span>to</span>
        <select
          v-model.number="last"
          aria-label="Last bucket (exclusive end)"
          class="min-w-0 flex-1 rounded border bg-background p-1"
        >
          <option
            v-for="(label, i) in labels"
            :key="i"
            :value="i"
            :disabled="i < first"
          >
            {{ label.end }}
          </option>
        </select>
        <p
          class="w-full tabular-nums"
          aria-live="polite"
        >
          {{ labels[first]?.start }} – {{ labels[last]?.end }}
        </p>
        <Button
          size="sm"
          variant="ghost"
          @click="selecting = false"
        >
          Cancel
        </Button>
        <Button
          size="sm"
          @click="applyZoom"
        >
          Apply to dashboard
        </Button>
      </template>
    </div>
  </div>
</template>

<style scoped>
.plot { min-height: max(112px, var(--plot-height, 0px)); }

@container panel (width < 200px) or (height < 120px) {
  dl { gap: 2px; padding: 0; }
  dt {
    font-size: 11px;
    line-height: 16px;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    flex-shrink: 0;
  }
  .stat-reading {
    font-size: clamp(14px, min(17cqw, 40cqh), 32px);
    line-height: 1.15;
  }
  .plot { min-height: 56px; }
}
</style>
