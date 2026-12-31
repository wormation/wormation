import { cliReference, type GuideArticle } from '../topics'

export default {
  intro: 'Find recent workflow runs and open them to see what happened. This page is available to operators and higher roles.',
  sections: [
    { title: 'Compare failures', paragraphs: ['Failure rate counts failures among successes and failures. Focus the rate to compare the same filters over the preceding period. A change from 2.3% to 3.2% is +0.9 percentage points (pp). Choose All statuses before comparing outcomes. Select Statistics to explore the timeline and calendar.'] },
    {
      title: 'Identify the worker',
      paragraphs: [
        'Compare the Worker column on failed and successful runs. Point to a shortened ID to see all of it. It shows the worker handling the run or the one that finished it. Choose Refresh after a pause because another worker may have resumed the run.',
        'A dash means no worker ID is available. A run may still be queued or may have released its worker while waiting. Workers use a generated UUID by default. Several processes can share a configured ID.',
      ],
    },
    {
      title: 'Trace a slow request',
      paragraphs: ['If your installation exports OpenTelemetry traces, find the run in your tracing backend. Expand node and execute to compare individual attempts. For a plugin, expand plugin.operation to see outbound requests. An HTTP error can be followed by a successful fallback, so check the node outcome too.'],
    },
    {
      title: 'Clean up executions',
      steps: [
        'As a tenant administrator, select one flow. Under Available snapshots choose Clean up executions. The same action is available in the flow’s Executions drawer.',
        'Check the flow name, dates, outcomes and IDs. Manual cleanup ignores retention settings and list filters. It includes recent completed runs and runs outside the current date range.',
        'Choose the delete button, then check the flow and count again. Choose Delete permanently or Cancel. Each batch contains up to 40 runs. Review again for another batch or if history changed.',
      ],
      paragraphs: ['You lose the selected inputs, outputs, logs and retry options permanently. Active runs, saved flow revisions and execution statistics stay available.'],
    },
    { title: 'Read the summary after cleanup', paragraphs: ['All matching executions includes expired snapshots. Available snapshots shows only details you can still open. Deleting an individual run with the trash button also removes it from the summary.', 'Expired history is grouped into complete UTC hours after 30 days and days after 365 days. The displayed time range expands to include whole matching buckets. Select a flow to check its retention limits.'] },
    {
      title: 'Find a run',
      steps: [
        'Use Flow, Status, Trigger source, and Created to narrow the results. The summary describes the runs matching the selected filters and time range.',
        'Runs are grouped by day, newest first, in your local time. Point to a time to see the full date. Select a run to open it.',
        'Choose Refresh for new results or Clear filters to broaden the list again.',
      ],
    },
    {
      title: 'Find matching items in a completed run',
      paragraphs: [
        'Select a run, then choose Logs beside Trace. Filter by level to find messages from the Log nodes that ran. For example, expand Needs review and choose Inspect item beside an order to open its original output row.',
        'The names and messages come from that execution. If its data policy discarded the output, only item totals remain. Older Log nodes also show totals only.',
      ],
    },
    {
      title: 'Copy an execution to the canvas',
      id: 'copy-to-canvas',
      paragraphs: [
        'If you can edit a standalone flow, choose Copy to canvas (the pencil icon on wide screens) on a finished run. The draft opens with the execution’s status, input and output on every node. Nothing runs. If a node failed, it opens with its error. Otherwise the trigger opens. RSS opens on its output so you can see the story even if you ran it with empty input.',
        'The trigger’s output is pinned, and saving stores it in the flow. If other nodes are pinned, you are asked first, because their pins would hide this execution’s data. One Undo restores them. Output larger than 1 MiB is not pinned, but Execute still replays it.',
        'Change a parameter and choose Test this node to run only that node with the recorded input. Run from here reuses a node’s recorded output and runs what follows. Execute runs the whole draft with the original event as $run.input. If you edit the pinned data, $run.input comes from Run input instead.',
        'Not in this execution marks nodes that were added or replaced since. Exit debugging returns to normal editing and keeps your changes and the pinned trigger.',
        'To inspect without editing, select the run, then open a node and select Input or Output. Copy to canvas is hidden when the trigger output is unavailable. By default, output is discarded after successful runs. To debug future successes, open Flow settings → History and set Keep node data for to All runs. This cannot restore discarded output.',
      ],
    },
    {
      title: 'Investigate a failure',
      id: 'failure',
      steps: [
        'Set Status to Failed and select the run you want.',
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
