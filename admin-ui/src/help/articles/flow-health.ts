import type { GuideArticle } from '../topics'

export default {
  intro: 'In Flows, select Overview next to Archive and open Health to see which published flows need attention and why. Drafts and archived flows are not listed.',
  sections: [
    {
      id: 'inspect',
      title: 'Find and fix a problem',
      steps: [
        'Read the summary at the top. It shows how many published flows need attention.',
        'Look under Needs attention. Failing flows come first, then warnings.',
        'Read the problem below the flow name. It names the cause, the node and the time.',
        'Select the button next to the problem to open the failed execution, the trigger, the node or the target flow.',
        'After the fix, return to Health and select Refresh.',
      ],
    },
    {
      id: 'states',
      title: 'What the states mean',
      paragraphs: [
        'Failing means that the latest execution failed, a trigger does not work, or a called flow or package is not available.',
        'Warning means that executions failed in the last 24 hours but the latest one succeeded, that a new version has not finished an execution since the last failure, or that the error flow is switched off.',
        'Healthy means that no problem was found. Inactive flows are switched off. An inactive sub-flow is still checked if other flows called it in the last 24 hours.',
        'Only production executions count. Tests in the editor do not change the state.',
      ],
    },
    {
      id: 'activity',
      title: 'Read the 24-hour activity',
      paragraphs: ['Each bar is one hour, with the current hour on the right. Red marks failed executions. Every chart has its own scale, so compare the numbers below the bars when you compare flows.'],
    },
    {
      id: 'details',
      title: 'Filter the list and see details',
      paragraphs: [
        'The colored bar shows the share of failing, warning, healthy and inactive flows. Select a total below it to show only that group, or search by flow name.',
        'Open Details to see all triggers, dependencies, AI models and node types of the published version. Show executions lists the executions of the flow.',
      ],
    },
    {
      id: 'export',
      title: 'Export published flows',
      paragraphs: ['Editors and higher roles can use Export published flows to download the published versions in a single bundle. To export selected drafts, use the bundle action in Flows.'],
    },
  ],
} satisfies GuideArticle
