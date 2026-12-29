import type { GuideArticle } from '../topics'

export default {
  intro: 'Open AI to review the current UTC month and the resources configured in this tenant.',
  sections: [
    {
      title: 'Check what needs attention',
      figures: [{
        file: 'ai-overview.png', width: 1920, height: 533,
        alt: 'AI overview showing monthly requests, spending, budget and configured resources.',
        caption: 'Monthly activity appears beside the resources saved in this tenant.',
      }],
      steps: [
        'Follow a warning about unresolved configurations to Used Models. A node may be missing its credential or model.',
        'Review known spend and the remaining monthly limits. Open Usage to see how much comes from provider prices and how much is estimated.',
        'Choose a model under Top models by requests to inspect its daily usage. The percentage is its share of recorded requests this month.',
      ],
    },
    {
      title: 'Find AI resources',
      paragraphs: [
        'Configured now counts saved references, including flows with no recent activity. Choose an entry to review models, credentials, skills, MCP servers or the Flow assistant. Administrators can change the assistant settings.',
      ],
    },
  ],
} satisfies GuideArticle
