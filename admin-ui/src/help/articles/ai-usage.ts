import type { GuideArticle } from '../topics'

export default {
  intro: 'Review monthly AI usage for the whole tenant. Months start at midnight UTC.',
  sections: [
    {
      title: 'Read usage',
      paragraphs: [
        'Input and output tokens include agent previews and the flow assistant. Known spend includes prices reported by Opper and OpenRouter decisions, plus estimates from credential rates when a price is missing.',
        'Each recorded price is rounded to a millionth of a US dollar. Source unknown means an earlier amount has no breakdown. Check the provider invoice for final charges.',
      ],
      figures: [
        {
          file: 'ai-usage.png',
          width: 1152,
          height: 1423,
          alt: 'AI usage showing monthly token and USD limits above the daily activity chart.',
          caption: 'Monthly limits cover the whole tenant. Filters apply to the details below.',
        },
      ],
    },
    {
      title: 'Compare requests',
      steps: [
        'Choose a period or enter up to 93 inclusive UTC days. Combine provider, model, credential, flow ID and source filters, then select Apply filters.',
        'Expand Daily values for precise counts. Choose Model, Credential, Flow or Source to group the same requests. Share is calculated across all matching pages.',
        'Sort by Known spend (USD) and apply the filters to find expensive flows or models. Price coverage is the percentage of recorded requests with a price. The average includes only priced requests, including reported zeros.',
        'Follow a model to Used Models or a flow to its editor. Filtering leaves the monthly budget and history unchanged.',
      ],
      paragraphs: [
        'Each recorded model response counts once. A repair is another request, an embedding batch counts once, and replayed agent steps add no calls. Partial prices include only the priced requests.',
        'Daily detail covers this month and the previous 12 months from the start of recording. Earlier or mixed-worker periods can have missing detail. Monthly totals remain available.',
      ],
    },
    {
      title: 'Manage the token budget',
      steps: [
        'Administrators can enter a monthly token limit and select Save budget. Use Remove budget to clear the token limit.',
        'Enter Monthly USD with up to six decimal places and select Save limit. Use Remove limit to clear only the spending limit.',
        'Reaching either limit blocks new work. Zero blocks immediately. Unpriced calls add no recorded spend, and active batches can exceed the limit. Both limits reset on the first day of the month at midnight UTC.',
      ],
    },
  ],
} satisfies GuideArticle
