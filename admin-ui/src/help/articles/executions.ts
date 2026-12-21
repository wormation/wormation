import { cliReference, type GuideArticle } from '../topics'

export default {
  intro: 'Find recent workflow runs and open them to see what happened. This page is available to operators and higher roles.',
  sections: [
    { title: 'Compare failures', paragraphs: ['Failure rate counts failures among successes and failures. Focus the rate to compare the same filters over the preceding period. A change from 2.3% to 3.2% is +0.9 percentage points (pp). Choose All statuses before comparing outcomes. Select Statistics to explore the timeline and calendar.'] },
    {
      title: 'Trace a slow request',
      paragraphs: ['If your installation exports OpenTelemetry traces, find the run in your tracing backend. Expand node and execute to compare individual attempts. For a plugin, expand plugin.operation to see outbound requests. An HTTP error can be followed by a successful fallback, so check the node outcome too.'],
    },
    { title: 'Read the summary after cleanup', paragraphs: ['All matching executions includes expired snapshots. Available snapshots shows only details you can still open. Explicit deletion also removes the run from the summary.', 'Expired history is grouped into complete UTC hours after 30 days and days after 365 days. The displayed time range expands to include whole matching buckets. Select a flow to check its retention limits.'] },
    {
      title: 'Find a run',
      steps: [
        'Use Flow, Status, Trigger source, and Created to narrow the results. The summary describes the runs matching the selected filters and time range.',
        'Choose Refresh for new results or Clear filters to broaden the list again.',
      ],
    },
    {
      title: 'Find matching items in a completed run',
      paragraphs: [
        'Choose Open, then Logs beside Trace. Filter by level to find messages from the Log nodes that ran. For example, expand Needs review and choose Inspect item beside an order to open its original output row.',
        'The names and messages come from that execution. If its data policy discarded the output, only item totals remain. Older Log nodes also show totals only.',
      ],
    },
    {
      title: 'Debug with recorded trigger data',
      paragraphs: [
        'If you can edit a standalone flow, choose Debug on a finished run. Recorded input shows the items the trigger received. Select Original event ($run.input) when available to see the complete request. Recorded output shows the items passed to the next node. RSS opens on the output so you can see the story even if you ran it with empty input.',
        'Choose Execute when you are ready to replay the recorded output. To inspect without editing, choose Open, then open the trigger and select Input or Output.',
        'Debug is hidden when the trigger output is unavailable. Keep data on error discards output after successful runs. To debug future successes, choose Keep all data in the flow settings before they run. This cannot restore discarded output.',
      ],
    },
    {
      title: 'Investigate a failure',
      id: 'failure',
      steps: [
        'Set Status to Failed and select Open on the run you want.',
        'In the read-only execution view, read the banner. If it names a failed node, choose Show node to see the error and any retained node data. Use Copy error when you need to share the details.',
        'Choose Dismiss error (×) to close the banner above the canvas. You can still select the failed node to see its error.',
        'If the run has no error or its data was discarded, use the information still shown in the execution, such as the run status and time.',
      ],
      figures: [{
        file: 'execution-failure.png',
        width: 555,
        height: 94,
        alt: 'Failed execution banner for HTTP Request with a 404 message and Show node and Copy error controls.',
        caption: 'The error banner shows why the run failed. Show node opens the affected step.',
      }],
    },
    { title: 'Investigate from a terminal', paragraphs: ['Use wormationctl run list --status failed to find failures, then pass an execution ID to wormationctl run inspect.'], links: [cliReference] },
  ],
} satisfies GuideArticle
