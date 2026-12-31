import type { GuideArticle } from '../topics'

export default {
  intro: 'Open Flows → Overview → Schedules to see when each trigger is due. Operators also see recorded runs alongside upcoming starts in both Timeline and Calendar.',
  sections: [
    {
      id: 'compare',
      title: 'Find schedules that start together',
      steps: [
        'Timeline and Calendar open with Active selected. This includes scheduled and overdue triggers, even if their next start falls outside the displayed period. Choose All states to include inactive schedules and past runs of removed triggers, or Inactive to see only deactivated flows.',
        'Search by flow, trigger, ID or cron expression. Inactive flows have no upcoming starts. Draft changes appear after publication.',
        'Choose 1h, 6h, 12h or 24h. Follow a vertical line to compare triggers. Use the arrows to change periods and Now to follow the current hour again.',
        'Switch to Calendar to compare dates or hours. Changing the display time zone keeps the saved rules intact.',
        'Select a count to see the individual times. A plus sign means at least that many starts. Counts cover the schedules on the current page. Use Next page to see more.',
      ],
    },
    {
      id: 'history',
      title: 'See which schedules fired',
      steps: [
        'In All, the timeline opens with 18 hours of recorded runs to the left of Now and six hours of upcoming starts to the right. Filled marks show outcomes. Outlines show predictions. Choose Executed for past runs or Upcoming to plan ahead.',
        'Select the failed count or choose Failed under Run outcome to narrow the results. In Calendar, Latest failure jumps to the most recent interval with a failure on this page. Choose All to restore both past and upcoming activity.',
        'Select a filled mark or a recorded agenda entry to inspect creation times, outcomes and durations. Each color under a grouped count represents an outcome. Use Failures only to find errors in a mixed group, or Older runs and Newer runs to page through it. Open execution takes you to the recorded run.',
        'History only identifies a trigger that has recorded runs but no current published rule. Retries and expired snapshots are excluded. Queueing and downtime can make creation times differ from scheduled times. A gap alone cannot tell you whether a trigger was skipped.',
      ],
    },
    {
      id: 'calendar',
      title: 'Find a busy hour or a quiet window',
      steps: [
        'Week compares hours across seven days. Day breaks each hour into four quarters. Month compares dates and highlights infrequent triggers. Stronger shading indicates more activity within the displayed period.',
        'Choose Starts to count recorded and upcoming starts, or Schedules to count each trigger once per interval. One trigger running every five minutes contributes 12 starts and one schedule in a full hour.',
        'Select an interval to see the flows behind its count. A dot marks recorded runs and red flags failures. The success rate compares successes with all successes and failures. A dash means no activity on this page. A question mark warns of expired history in that interval. Highest shown compares lower bounds when projected counts are capped.',
        'Use the arrow keys to move through the grid and Enter to inspect a cell. The agenda groups triggers with the same first start. Select a trigger for all its exact times, or open a day or the one-hour timeline to zoom in.',
        'Use Hide from calendar beside a frequent trigger to see quieter periods. Select its name above the grid to restore it. This only changes your view. First empty jumps to the first future interval with no starts for the visible schedules.',
      ],
    },
    {
      id: 'inspect',
      title: 'Check the published rule',
      paragraphs: [
        'Select a trigger or start to check its cron expression, published time zone, missed-run policy and next due time. Overdue means a scheduled time is more than five minutes past due. Unregistered means the active flow has no scheduler entry for that trigger.',
        'Open node takes you to the current draft. Publish edits to change the live rule. Operators can follow Schedule executions for this flow to check actual runs from all its schedules.',
      ],
    },
  ],
} satisfies GuideArticle
