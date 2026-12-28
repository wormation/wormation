import type { GuideArticle } from '../topics'

export default {
  intro: 'Find the saved flows and credentials that depend on a model. Recorded requests remain under the model selected when the request ran.',
  sections: [
    {
      title: 'Trace a model to a node',
      figures: [{
        file: 'used-models.png', width: 1152, height: 741,
        alt: 'Retired model expanded to show the Support reports credential and the Reply to ticket node.',
        caption: 'The draft inherits this model from its credential. Open node takes you to the matching draft.',
      }],
      steps: [
        'Search by model, credential, flow or node. Set the period for request counts and select Apply filters. Archived flows are hidden unless you include them.',
        'Expand the provider and model, then the credential. Check whether each node uses an override, the credential default or a built-in fallback. Requests are counted once per flow and credential across all its nodes.',
        'Select Open node to inspect the draft. Open flow means the binding may only exist in the publication. Review and test changes before publishing. Use Back to return to the same list.',
        'Select View usage to compare recorded activity. History only means the model has activity without a matching current binding.',
        'Reported amounts come from the provider. Estimates use credential prices. A partial total excludes calls without a price.',
      ],
    },
    {
      title: 'Check a retirement notice',
      paragraphs: [
        'Deprecated means a provider announced removal. Retired means the shutdown date has arrived. Follow Provider notice and check compatibility before changing a model.',
        'The initial list covers selected direct OpenAI API models, reviewed 28 December 2026. Unknown means there is no matching notice. Verify gateway routes, local models and custom endpoints with their operator.',
      ],
    },
  ],
} satisfies GuideArticle
