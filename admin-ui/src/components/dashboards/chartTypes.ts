import {
  BarChart3, ChartArea, ChartRadar, Columns3, Funnel, Gauge, Hash, LayoutDashboard,
  LineChart, Network, PieChart, Table2,
} from '@lucide/vue'
import type { ChartConfig } from '@/lib/dashboards'

export const chartTypes = [
  { kind: 'stat', label: 'Single value', description: 'Show one count, total or average', icon: Hash },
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
