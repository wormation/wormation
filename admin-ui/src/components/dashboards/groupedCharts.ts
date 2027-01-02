import type { EChartsCoreOption } from 'echarts/core'

import {
  chartThemeTokens, formatCompactAxis, formatExactValue, resolveCategoryLabel, statValue,
  type Panel, type QueryResult,
} from '@/lib/dashboards'

interface Branch {
  id: string
  name: string
  exact?: string
  value?: number
  children?: Branch[]
}

// Keep raw path identities separate even when two option or link labels coincide.
export function hierarchyRows(result: QueryResult, unit: string): Branch[] {
  const roots: Branch[] = []
  const nodes = new Map<string, Branch>()
  const depth = result.columns.length - 1
  for (const row of result.rows) {
    let siblings = roots
    for (let i = 0; i < depth; i++) {
      const id = JSON.stringify(row.slice(0, i + 1))
      let node = nodes.get(id)
      if (!node) {
        node = { id, name: resolveCategoryLabel(row[i], result.columns[i], result) }
        nodes.set(id, node)
        siblings.push(node)
      }
      if (i + 1 < depth) {
        siblings = node.children ??= []
      } else {
        const value = row[depth]
        if (value != null && Number.isFinite(Number(value))) node.value = Number(value)
        node.exact = formatExactValue(value, result.columns[depth], unit, undefined, result)
      }
    }
  }
  return roots
}

export function plotWarning(panel: Panel, result: QueryResult): string | undefined {
  const { kind } = panel.chart
  if (!['gauge', 'funnel', 'treemap', 'parallel', 'radar'].includes(kind)) return
  const values = result.rows.flatMap((row) => row.slice(panel.query.dimensions.length))
  if (!values.length || values.every((v) => v == null)) return 'No data'
  if (values.some((v) => v == null || String(v).trim() === '' || !Number.isFinite(Number(v)))) {
    return 'Choose numeric measures with a value for every group.'
  }
  if (kind === 'funnel' || kind === 'treemap') {
    if (values.some((v) => Number(v) < 0)) return 'This chart requires nonnegative values.'
    if (values.every((v) => Number(v) === 0)) return 'All values are zero.'
  }
}

export function groupedChartOption(panel: Panel, result: QueryResult, theme: ReturnType<typeof chartThemeTokens>, compact = false): EChartsCoreOption | undefined {
  const { chart, display } = panel
  const { rows, columns } = result
  const { unit } = display
  const color = theme.palette
  const text = { color: theme.text, fontSize: 11 }
  const tooltip = {
    trigger: 'item', renderMode: 'richText', confine: true,
    backgroundColor: theme.popover, borderColor: theme.border, textStyle: text,
    formatter: ({ name, data }: { name: string; data?: { exact?: string } }) =>
      data?.exact == null ? name : `${name}\n${data.exact}`,
  }
  if (chart.kind === 'gauge') {
    const raw = rows[0]?.[0]
    const width = compact ? 4 : 10
    return {
      color, tooltip,
      series: [{
        type: 'gauge', min: chart.min, max: chart.max, splitNumber: 4, radius: '86%',
        center: ['50%', '51%'], progress: { show: true, width, roundCap: true },
        axisLine: { lineStyle: { width, color: [[1, theme.border]] } },
        axisTick: { show: false }, splitLine: { show: !compact, length: 5, lineStyle: { color: theme.muted } },
        axisLabel: { ...text, show: !compact, distance: 12, formatter: (v: number) => formatCompactAxis(v) },
        pointer: { width: 4, length: '55%' },
        title: { ...text, show: !compact, offsetCenter: [0, '88%'] },
        detail: { color: theme.text, fontSize: compact ? 12 : 18, offsetCenter: [0, '58%'], formatter: () => statValue(panel, result) },
        data: [{
          name: columns[0]?.label, value: Math.max(chart.min, Math.min(chart.max, Number(raw))),
          exact: formatExactValue(raw, columns[0], unit, undefined, result),
        }],
      }],
    }
  }
  if (chart.kind === 'tree' || chart.kind === 'treemap') {
    const data = hierarchyRows(result, unit)
    if (chart.kind === 'tree') {
      return {
        color, tooltip,
        series: [{
          type: 'tree', data: [{ name: panel.title, children: data }], roam: true,
          top: compact ? 8 : 16, bottom: compact ? 8 : 16, left: '12%', right: compact ? '12%' : '29%', initialTreeDepth: -1,
          lineStyle: { color: theme.muted }, symbolSize: 8,
          label: { ...text, show: !compact, position: 'top', width: 90, overflow: 'truncate' },
          leaves: { label: { show: !compact, position: 'right', formatter: ({ data }: { data: Branch }) =>
            data.exact == null ? data.name : `${data.name}: ${data.exact}` } },
        }],
      }
    }
    return {
      color, tooltip,
      series: [{
        type: 'treemap', name: panel.title, data, top: 4, bottom: compact ? 4 : 30, left: 4, right: 4, roam: false,
        nodeClick: compact ? false : 'zoomToNode',
        levels: [{ upperLabel: { show: false } }],
        visibleMin: 0, upperLabel: { ...text, show: !compact && columns.length > 2, height: 22 },
        itemStyle: { borderWidth: 1, gapWidth: 2, borderColor: theme.border },
        label: { show: !compact, formatter: ({ data }: { data: Branch }) => `${data.name}\n${data.exact ?? ''}` },
        breadcrumb: { show: !compact, itemStyle: { color: theme.popover, borderColor: theme.border, textStyle: text } },
      }],
    }
  }
  if (chart.kind !== 'funnel' && chart.kind !== 'radar' && chart.kind !== 'parallel') return
  const measures = columns.slice(1)
  const groups = rows.map((row) => ({
    name: resolveCategoryLabel(row[0], columns[0], result),
    value: row.slice(1).map(Number),
    exact: measures.map((m, i) => `${m.label}: ${formatExactValue(row[i + 1], m, unit, undefined, result)}`).join('\n'),
  }))
  if (chart.kind === 'funnel') {
    return {
      color, tooltip,
      series: [{
        type: 'funnel', top: 8, bottom: 8, left: '4%', width: compact ? '92%' : '59%', gap: compact ? 0 : 2, sort: 'descending',
        label: { ...text, show: !compact, position: 'right', overflow: 'truncate', width: 96 },
        itemStyle: { borderColor: theme.border },
        data: groups.map((group) => ({ ...group, value: group.value[0] })),
      }],
    }
  }
  const legend = { show: !compact && display.show_legend, type: 'scroll', bottom: 0, textStyle: text }
  if (chart.kind === 'radar') {
    const indicator = measures.map((m, i) => {
      const values = groups.map((g) => g.value[i] ?? 0)
      const min = Math.min(0, ...values)
      const max = Math.max(0, ...values)
      return { name: m.label, min, max: max === min ? 1 : max }
    })
    return {
      color, tooltip, legend,
      radar: {
        indicator, axisName: { ...text, show: !compact }, radius: compact ? '82%' : '58%', center: ['50%', legend.show ? '46%' : '50%'],
        splitArea: { show: false }, splitLine: { lineStyle: { color: theme.border } },
        axisLine: { lineStyle: { color: theme.muted } },
      },
      series: [{ type: 'radar', data: groups, areaStyle: { opacity: 0.1 }, symbolSize: 5 }],
    }
  }
  return {
    color, legend, tooltip,
    parallel: { left: '15%', right: '15%', top: compact ? 4 : 36, bottom: compact ? 4 : legend.show ? 42 : 16 },
    parallelAxis: measures.map((m, dim) => ({
      dim, name: compact ? '' : m.label, type: 'value', nameTextStyle: text, axisLine: { lineStyle: { color: theme.muted } },
      // Parallel coordinates compute label visibility from the axis layout.
      axisLabel: { ...text, formatter: (v: number) => compact ? '' : formatCompactAxis(v) },
    })),
    series: groups.map((group) => ({
      name: group.name, type: 'parallel', lineStyle: { width: 2, opacity: 0.75 }, data: [group],
    })),
  }
}
