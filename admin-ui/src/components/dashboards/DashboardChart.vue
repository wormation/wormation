<script setup lang="ts">
import { BarChart, LineChart, PieChart } from 'echarts/charts'
import { DataZoomComponent, GridComponent, LegendComponent, TooltipComponent } from 'echarts/components'
import * as echarts from 'echarts/core'
import { SVGRenderer } from 'echarts/renderers'
import { AlertTriangle } from '@lucide/vue'
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'

import {
  chartThemeTokens,
  formatCompactAxis,
  formatExactValue,
  isAdditiveSumResult,
  resolveCategoryColor,
  resolveCategoryLabel,
  type Panel,
  type QueryResult,
} from '@/lib/dashboards'

echarts.use([BarChart, LineChart, PieChart, GridComponent, LegendComponent, TooltipComponent, DataZoomComponent, SVGRenderer])

const props = defineProps<{
  panel: Panel
  result: QueryResult
}>()

const container = ref<HTMLDivElement>()
let chart: echarts.ECharts | undefined
let resizeObserver: ResizeObserver | undefined
let themeObserver: MutationObserver | undefined

const isNegativePie = computed(() =>
  props.panel.chart.kind === 'pie'
  && props.result.rows.some((r) => {
    const val = Number(r[1])
    return Number.isFinite(val) && val < 0
  }),
)

function buildOption(): echarts.EChartsCoreOption {
  const theme = chartThemeTokens()
  const { panel, result } = props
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
      legend: panel.display.show_legend
        ? { bottom: 0, textStyle: { color: theme.muted, fontSize: 11 }, type: 'scroll', selectedMode: true, icon: 'circle', itemWidth: 8, itemHeight: 8 }
        : { show: false },
      graphic: totalLabel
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
        center: ['50%', panel.display.show_legend ? '44%' : '50%'],
        padAngle: panel.chart.donut ? 1.5 : 0,
        itemStyle: { borderRadius: panel.chart.donut ? 4 : 2 },
        label: {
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
  const showPoints = panel.chart.kind === 'line' ? panel.chart.show_points : false
  const connectGaps = panel.chart.kind === 'line' ? panel.chart.connect_gaps : false
  const useZoom = !isHorizontal && categories.length > 48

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
            smooth: 0.2,
            symbolSize: showPoints ? 6 : 0,
            lineStyle: { width: 2.2 },
            areaStyle: seriesCols.length <= 2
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
    legend: panel.display.show_legend && seriesCols.length > 1
      ? { bottom: useZoom ? 28 : 0, textStyle: { color: theme.muted, fontSize: 11 }, type: 'scroll', selectedMode: true, icon: 'circle', itemWidth: 8, itemHeight: 8 }
      : { show: false },
    dataZoom: useZoom
      ? [{ type: 'slider', height: 18, bottom: 4, borderColor: theme.border, textStyle: { color: theme.muted, fontSize: 10 } }]
      : undefined,
    grid: {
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

function render() {
  if (!container.value || isNegativePie.value) return
  if (!chart) {
    chart = echarts.init(container.value, undefined, { renderer: 'svg' })
  }
  chart.setOption(buildOption(), { notMerge: true })
}

onMounted(() => {
  render()
  if (container.value && typeof ResizeObserver !== 'undefined') {
    resizeObserver = new ResizeObserver(() => chart?.resize())
    resizeObserver.observe(container.value)
  }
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
  <div
    v-if="isNegativePie"
    class="flex h-full flex-col items-center justify-center gap-2 px-6 text-center"
  >
    <AlertTriangle class="size-5 text-warning" />
    <p class="text-sm font-medium">
      Negative values cannot be shown as a pie
    </p>
    <p class="max-w-xs text-xs text-muted-foreground">
      Switch this panel to a Bar chart or Table, or open View data to inspect exact values.
    </p>
  </div>
  <div
    v-else
    ref="container"
    class="h-full w-full"
    role="img"
    :aria-label="`${panel.title} chart. Use View data for the exact table.`"
  />
</template>
