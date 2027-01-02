import type { GuideArticle } from '../topics'

export default {
  intro: 'Monitor current KV Store readings alongside trends from Internal Tables and connected databases.',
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
        'Data panels with no time column are marked Not filtered by time. Rich Text stays visible across range changes and refreshes.',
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
      title: 'Add instructions and links with Rich Text',
      steps: [
        'Choose Rich Text on an empty dashboard, or choose Edit → Add panel → Rich Text.',
        'Give the panel a title, then use the formatting toolbar or switch to Markdown. Check the preview as you write. For example, explain which orders count and link to the team runbook.',
        'Choose Apply to see the text in your draft. Move it above the charts, adjust its size and click Save. Readers can expand the panel to read longer instructions.',
      ],
      paragraphs: [
        'Everyone who can read the dashboard can read the text, even when they cannot see the data behind a chart. Leave out secrets.',
        'Text needs no data source. Use up to 32 KiB of Markdown. Web and email links work; images, raw HTML and expressions stay inactive.',
      ],
      figures: [{
        file: 'dashboard-rich-text.png', width: 896, height: 536,
        alt: 'The Rich Text editor shows Markdown beside a preview of order instructions with a link to a runbook.',
        caption: 'Check the title, formatting and links in the preview before choosing Apply.',
      }],
    },
    {
      title: 'Edit data panels',
      steps: [
        'Click Edit in the dashboard toolbar.',
        'Choose Add panel and select a chart or table, or click the edit icon on an existing data panel.',
        'Pick a source: KV Store, an Internal Table by name and folder, or a PostgreSQL, MySQL, MariaDB, or SQL Server credential (Editors with credentials:read). Always prefer a read-only database user.',
        'Choose Single value for one measure across all matching rows. Count rows starts at zero when nothing matches. An empty average shows No data.',
        'Choose Last value to show a field from the latest matching row. For example, choose Status and order by Created. Use an increasing ID as the tie-breaker. Without an explicit order, the time column sets the order. Internal Tables can also use table row order. A null in the last row stays null.',
        'For a Single value from an Internal Table or database, enter a Measure label under Data → Measures to name the reading above the value. Leave it empty to use the generated label. The panel title is separate.',
        'Choose Area for a filled time series or use Bar, Line, Pie or Table. Configure the fields, filters and time column. Switching between Line and Area keeps your settings.',
        'Resize any panel by dragging its right edge, bottom edge or corner. For a small tile, choose 1 or 2 columns and C for Compact (80 px). On narrow panels open Panel size and actions. Click Save. Expand a panel to see the full chart and controls.',
        'In Edit, drag a panel to Drop on own row or turn on Own row beside the size controls. The panel keeps its width. Use Move panel earlier or Move panel later to reposition it.',
        'To put panels side by side, drag one onto the left or right side of the other, or drop it on Place beside in the empty part of the row. Choose widths that fit within 12 columns and click Save.',
        'New Single value panels hide their header by default. Toggle Hide panel header in the panel editor or use the crossed-eye button beside the height controls. To expand a panel with a hidden header or view its data, hover over it or tab to Panel actions. On touchscreens tap the three dots.',
      ],
    },
    {
      title: 'Monitor a heartbeat with KV Store',
      steps: [
        'Have a flow set heartbeat.erp to Boolean true after each successful sync. For a five-minute schedule, set Expires after to 900 seconds.',
        'Add a Single value panel. Choose KV Store and enter heartbeat.erp or search for the key. For an object such as erp.sync, put processed or items[0].price in Property. Gauge requires a number. Table accepts up to 50 selections.',
        'Enable Single value formatting. Add a Boolean mapping from true to Healthy and choose green. Enable Missing or expired key and enter No heartbeat. Give stored null its own label if needed.',
        'Apply the panel, save the dashboard and choose a refresh interval. KV readings always show the current value, independent of the dashboard time range. Expiring readings are checked again at their deadline.',
      ],
      paragraphs: [
        'Single value supports every KV type. Dates and other simple values need only a key. If a saved panel still has a property for a date, edit the panel, choose Use whole value, then apply and save. For date formatting, use Single value formatting → Date display.',
        'Objects and arrays appear as JSON. Leave Property empty to show the whole value, including all its fields. Select a property or an array element to limit what readers see and download.',
        'Reading a KV panel requires kv:read. Manual and triggered runs share the keys. All dashboard readers can see titles. Store secrets in Credentials.',
        'On any Single value panel, use Add base and Add threshold to label numeric ranges. Each threshold includes its lower bound. Exact mappings win. Choose Relative time and Stale after for a date and time. Elapsed time uses the reading itself. View data and exports keep the underlying reading.',
      ],
    },
    {
      title: 'Group by hour, weekday or your own rule',
      id: 'group-by-expression',
      steps: [
        'Add a Bar, Pie or another grouped chart and choose a date or time column under Dimension.',
        'Choose Hour of day to combine all days into 24 hours, Day of week (1 is Monday) or Month of year. Hour on the timeline keeps every hour of every day apart.',
        'For your own groups choose Expression. $json holds the source row, for example {{ $json.total >= 100 ? "Large" : "Small" }} or {{ floor($json.total / 50) * 50 }}. The live preview shows the result.',
        'Enter a group name for axes, tables and downloads.',
      ],
      figures: [{
        file: 'dashboard-expression.png', width: 465, height: 466,
        alt: 'A bar chart grouped by the Hour of day expression with the group name Hour.',
        caption: 'Shortcuts fill in the expression. Edit it to build your own groups.',
      }],
      paragraphs: [
        'Bar charts and grouped tables show all 24 hours, 7 weekdays or 12 months, with zero for counts. Rows without a value appear as (empty).',
        'Expressions use the dashboard time zone. When clocks go back, both 02:00 hours count as 02. Combine conditions with &&, || and !. Line and Area always use a time bucket.',
      ],
    },
    {
      title: 'Filter panel data',
      id: 'panel-filters',
      paragraphs: [
        'Add conditions under Filters and combine them with All (AND) or Any (OR). Text columns offer contains, starts with, ends with and their opposites.',
        'Not equals, Not contains, Not starts with and Not ends with include rows without a value. Add an is not empty condition to leave those out. Panels saved with the earlier database filter show it as not equals, skip empty.',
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
        'Click View data on a chart or table to inspect the exact values in an accessible table. Bigint, decimal, money, and duration values are returned as strings so precision is preserved.',
        'Choose JSON for raw values, nulls and time information, or CSV for labeled columns and display units. Both downloads use the displayed sort order. Export current page downloads just that page. Check the row count and any limit notice before exporting.',
        'Viewers need dashboards:read, plus kv:read for KV Store or tables:read for Internal Tables. Database panels require the Operator role and runs:read. Creating or modifying database panels requires credentials:read.',
      ],
    },
  ],
} satisfies GuideArticle
