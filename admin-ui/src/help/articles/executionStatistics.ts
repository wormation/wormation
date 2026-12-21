import type { GuideArticle } from '../topics'

export default {
  intro: 'Open Statistics from Executions to find when failures rose. The filters and time range travel with you. Refresh advances a relative range.',
  sections: [
    {
      title: 'Locate a spike',
      steps: [
        'Use All statuses. The breakdown counts every run. Only successes and failures contribute to the two rates.',
        'Focus Failure rate for the earlier period and the change in percentage points. A dash means no eligible runs. A gap in elapsed time means no finished run with a start time.',
        'Select a Failed segment or expand Interval data table and choose its count. Open a retained snapshot, then use browser Back to return.',
      ],
      figures: [{ file: 'execution-statistics.png', width: 1072, height: 510, alt: 'Status shares, execution volume, failure rate and average elapsed time on the same UTC timeline.', caption: 'Compare the number of failures with the volume of runs at that time.' }],
    },
    {
      title: 'Check a date',
      paragraphs: ['Month buttons set the whole range in UTC. This month runs through now. A star marks a partial day. Focus a date for the counts, then select it to inspect snapshots. The totals include expired runs, so a date can have failures and no remaining snapshots.'],
    },
  ],
} satisfies GuideArticle
