import type { GuideArticle } from '../topics'

export default {
  intro: 'Review monthly AI usage for the whole tenant. Months start at midnight UTC.',
  sections: [
    {
      title: 'Read usage',
      paragraphs: [
        'Input and output tokens include agent previews and the flow assistant. Estimated costs include only requests with pricing information. Check the provider invoice for actual charges.',
      ],
      figures: [
        {
          file: 'ai-usage.png',
          width: 1152,
          height: 509,
          alt: 'AI usage with a monthly token limit and separate input and output counts.',
          caption: 'Compare this month’s token usage with the tenant limit.',
        },
      ],
    },
    {
      title: 'Manage the token budget',
      steps: [
        'Administrators can enter a monthly token limit and select Save budget. Zero blocks new requests. Requests already running can take the total above the limit.',
        'Select Remove budget to allow requests without a tenant limit. Per-node limits still apply.',
      ],
    },
  ],
} satisfies GuideArticle
