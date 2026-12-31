import type { GuideArticle } from '../topics'

export default {
  intro: 'Tenant administrators and owners can configure the Flow assistant for editors in the active tenant.',
  sections: [
    {
      title: 'Ask about a skill',
      paragraphs: [
        'In AI → Skills or an AI Agent’s skill editor, choose Ask Flow Assistant to work on the current draft. Send shares unsaved skill text, tool aliases and your conversation with the configured provider. Tool purposes, bindings and run samples stay out of skill requests.',
        'Review suggested edits and choose Apply or Discard. The assistant cannot run the skill, save it or publish it.',
      ],
    },
    {
      title: 'Enable the assistant and choose its model',
      steps: [
        'In the account menu, open Admin settings and select Flow assistant.',
        'Choose an AI provider credential. Use Find models to search by provider, region or model ID, or enter an exact ID under Default model. Opper lists deployed dynamic routes first and applies the selected key’s access rules.',
        'Turn on Enable Flow assistant and select Save settings. Editors can then select the sparkles button next to Help in the app header.',
      ],
      paragraphs: ['The assistant is off for new tenants. It uses the model you choose here; it does not automatically pick a model. AI nodes and Workflow Chat use their own configuration.'],
    },
    {
      title: 'Ask about the current page',
      steps: [
        'Open a page such as Plugins, then select Flow assistant in the header. Check the User Guide topic shown on the right.',
        'Type a question, such as “How do I enable a plugin version?”, and select Ask assistant. Ask follow-up questions before closing the panel.',
      ],
      paragraphs: [
        'Outside the flow editor, the model receives the page’s guide text and recent conversation. It cannot inspect your settings or change them. Closing this panel or leaving the page clears the conversation from the panel.',
        'In the flow editor the same button opens tools for the current draft and execution. Review proposed edits before applying them.',
      ],
    },
    {
      title: 'Work with pinned outputs',
      paragraphs: [
        'Leave your data pinned when you ask for help. The editor sends pinned port names for draft edits and keeps the items local to the editor during review.',
        'A renamed node keeps its pins. Review any warning that an edit removes pinned output before choosing Apply to draft. Undo restores the previous draft and pins.',
        'If you edit a pin while reviewing a proposal, ask again to get a fresh proposal. Clearing pins will not reduce the model context.',
      ],
    },
    {
      title: 'Control run samples or turn off the assistant',
      paragraphs: [
        'Turn on Share a run input sample to let the assistant send a small input sample from the selected node to the model. This is off by default. Run statuses, error messages, and timing can still be shared.',
        'To stop new requests, turn off Enable Flow assistant and save. Requests that were already accepted can finish. Your provider and model stay saved for when you turn the assistant back on.',
      ],
    },
  ],
} satisfies GuideArticle
