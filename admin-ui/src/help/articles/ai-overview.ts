import type { GuideArticle } from '../topics'

export default {
  intro: 'Open AI to review model warnings, the current UTC month and the resources configured in this tenant.',
  sections: [
    {
      title: 'Check what needs attention',
      figures: [{
        file: 'ai-overview.png', width: 1152, height: 657,
        alt: 'AI overview showing one retirement warning, monthly requests, budget and configured resources.',
        caption: 'The warning includes a model used only by a draft. No published flows are affected.',
      }],
      steps: [
        'Follow a retirement warning to Used Models. Expand a model and its credential to open the affected flows.',
        'Check unresolved configurations separately. A node may be missing its credential or model.',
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
