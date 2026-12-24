import type { GuideArticle } from '../topics'

export default {
  intro: 'Dashboards let you build bar, line, pie, and table visualizations from Internal Tables and connected databases without writing SQL.',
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
        'The selected time range and auto-refresh interval stay in the URL so you can share links or use browser Back. Auto-refresh pauses automatically when the browser tab is hidden.',
        'Panels with no time column are marked Not filtered by time.',
      ],
    },
    {
      title: 'Edit panels',
      steps: [
        'Click Edit in the dashboard toolbar.',
        'Choose Add panel or click the edit icon on an existing panel.',
        'Pick a source: an Internal Table, or a PostgreSQL, MySQL, MariaDB, or SQL Server credential (Editors with credentials:read). Always prefer a read-only database user.',
        'Select Bar, Line, Pie, or Table and configure dimensions, optional split series, measures, nested literal filters, time column, and display labels.',
        'Arrange panels with drag-and-drop or the arrow buttons, pick width (3, 4, 6, 8, or 12 columns) and height, then click Save.',
      ],
    },
    {
      title: 'Exact data and permissions',
      paragraphs: [
        'Click View data on any panel to inspect the exact values in an accessible table. Bigint, decimal, money, and duration values are returned as strings so precision is preserved.',
        'Viewers need dashboards:read (and tables:read for Internal Table panels). Database panels require the Operator role and runs:read. Creating or modifying database panels requires credentials:read.',
      ],
    },
  ],
} satisfies GuideArticle
