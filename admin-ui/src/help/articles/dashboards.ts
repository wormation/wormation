import type { GuideArticle } from '../topics'

export default {
  intro: 'Track a total, compare trends and download filtered data from Internal Tables and connected databases.',
  sections: [
    {
      title: 'Browse and manage dashboards',
      paragraphs: [
        'Open Dashboards from the primary navigation bar next to Tables. Search by name or description, or open a dashboard to view its panels.',
        'Editors can create new dashboards, duplicate existing ones, and delete dashboards they no longer need.',
      ],
    },
    {
      title: 'Time filter and refresh',
      paragraphs: [
        'Use the toolbar time filter to narrow all time-filtered panels to a shared half-open interval. Presets include the last 15 minutes through 90 days, Today, This week, This month, This year, and a custom range.',
        'The custom range fields use UTC. Hover over a field to see its exact instant. The selected time range and auto-refresh interval stay in the URL so you can share links or use browser Back. Auto-refresh pauses automatically when the browser tab is hidden.',
        'Panels with no time column are marked Not filtered by time.',
      ],
    },
    {
      title: 'Zoom in on a spike',
      steps: [
        'On a Line, Area or time-based Bar chart with a time filter, choose Select time range. Drag across the chart or choose the first and last buckets. Check the time zone and offsets, especially when clocks change.',
        'Choose Apply to dashboard to update all time-filtered panels. The end instant is excluded. The chart slider alone changes only the visible portion of the chart.',
        'Copy the URL to share this interval. Use Back to undo a selection or Reset range to restore the saved default. Refresh keeps a custom interval fixed.',
      ],
      figures: [{
        file: 'dashboard-range.png', width: 1072, height: 339,
        alt: 'An hourly revenue area chart with the two buckets from 10:00 until 12:00 UTC selected.',
        caption: 'Check the start and end before applying the selection to every time-filtered panel.',
      }],
    },
    {
      title: 'Edit panels',
      steps: [
        'Click Edit in the dashboard toolbar.',
        'Choose Add panel or click the edit icon on an existing panel.',
        'Pick a source: an Internal Table, or a PostgreSQL, MySQL, MariaDB, or SQL Server credential (Editors with credentials:read). Always prefer a read-only database user.',
        'Choose Single value for one measure across all matching rows. Count rows starts at zero when nothing matches. An empty average shows No data.',
        'Choose Area for a filled time series or use Bar, Line, Pie or Table. Configure the fields, filters and time column. Switching between Line and Area keeps your settings.',
        'Arrange panels with drag-and-drop or the arrow buttons, pick width (3, 4, 6, 8, or 12 columns) and height, then click Save.',
      ],
    },
    {
      title: 'Choose a chart for grouped data',
      paragraphs: [
        'Gauge places one measure on a scale. Set the minimum and maximum, for example 0 and 100 for a percentage. The needle stops at the scale limits and the number shows the actual value.',
        'Funnel ranks stages by size. Choose one category and one nonnegative measure, such as the number of orders at each stage.',
        'Tree and Treemap group rows by up to three levels, in parent-to-child order. Try Country, then City. Tree shows the branches. Treemap sizes each rectangle by a nonnegative measure.',
        'Parallel compares two to five measures for each category. Radar compares three to five. Choose numeric measures with values for every group. The axes use separate scales.',
        'Radar shows up to ten groups. Funnel, Tree, Treemap and Parallel show up to fifty. View data and downloads include the displayed groups, with a column for each level and measure.',
      ],
    },
    {
      title: 'Exact data and permissions',
      paragraphs: [
        'Click View data on any panel to inspect the exact values in an accessible table. Bigint, decimal, money, and duration values are returned as strings so precision is preserved.',
        'Choose JSON for raw values, nulls and time information, or CSV for labeled columns and display units. Both downloads use the displayed sort order. Export current page downloads just that page. Check the row count and any limit notice before exporting.',
        'Viewers need dashboards:read (and tables:read for Internal Table panels). Database panels require the Operator role and runs:read. Creating or modifying database panels requires credentials:read.',
      ],
    },
  ],
} satisfies GuideArticle
