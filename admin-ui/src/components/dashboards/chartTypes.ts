import {
  BarChart3, ChartArea, ChartRadar, Columns3, Funnel, Gauge, Hash, LayoutDashboard,
  LineChart, Network, PieChart, Table2,
} from '@lucide/vue'
import type { ChartConfig, DashboardDefinition } from '@/lib/dashboards'

export const chartTypes = [
  { kind: 'stat', label: 'Single value', description: 'Show a current value or one measure', icon: Hash },
  { kind: 'bar', label: 'Bar', title: 'Bar chart', description: 'Compare categories or time buckets', icon: BarChart3 },
  { kind: 'line', label: 'Line', title: 'Time series', description: 'Track metrics across time', icon: LineChart },
  { kind: 'area', label: 'Area', title: 'Area chart', description: 'Compare filled time series', icon: ChartArea },
  { kind: 'pie', label: 'Pie', title: 'Pie / donut', description: 'Show shares of a total', icon: PieChart },
  { kind: 'table', label: 'Table', title: 'Data table', description: 'Display rows or grouped summaries', icon: Table2 },
  { kind: 'gauge', label: 'Gauge', description: 'Place one value on a scale', icon: Gauge },
  { kind: 'funnel', label: 'Funnel', description: 'Compare stages by size', icon: Funnel },
  { kind: 'tree', label: 'Tree', description: 'Explore a hierarchy of categories', icon: Network },
  { kind: 'treemap', label: 'Treemap', description: 'Size nested groups by value', icon: LayoutDashboard },
  { kind: 'parallel', label: 'Parallel', description: 'Trace groups across several axes', icon: Columns3 },
  { kind: 'radar', label: 'Radar', description: 'Compare profiles across measures', icon: ChartRadar },
] as const satisfies readonly {
  kind: ChartConfig['kind']
  label: string
  title?: string
  description: string
  icon: typeof Hash
}[]

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

// The server validates the definition. Check the version and variant before
// using it here, since an older UI may be talking to a newer server.
export function supportsDefinition(def: unknown): def is DashboardDefinition {
  if (!record(def) || typeof def.version !== 'number' || ![1, 2, 3, 4, 5].includes(def.version)
    || !record(def.default_range) || !Array.isArray(def.panels)) return false
  return def.panels.every((panel: unknown) => {
    if (!record(panel) || typeof panel.id !== 'string' || typeof panel.title !== 'string') return false
    if (panel.kind === 'rich_text') {
      return (def.version === 4 || def.version === 5) && typeof panel.text === 'string'
        && !['source', 'query', 'chart', 'display'].some(key => key in panel)
    }
    const chart = panel.chart
    if (record(panel.source) && panel.source.kind === 'kv_store' &&
      (def.version !== 5 || !Array.isArray(panel.source.selections) ||
       !panel.source.selections.every((s: unknown) => record(s) && typeof s.key === 'string'))) return false
    return !('kind' in panel) && !('text' in panel) && record(panel.source) && record(panel.query)
      && Array.isArray(panel.query.dimensions) && record(chart) && chartTypes.some(type => type.kind === chart.kind)
  })
}
