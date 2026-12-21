import { mcpGuide, type GuideArticle } from '../topics'

export default {
  intro: 'Give a coding agent access to selected Wormation tools under your account in this tenant.',
  sections: [
    {
      title: 'Connect an agent',
      steps: [
        'Open Client setup examples and choose your agent, or copy the MCP URL. Use OAuth without a bearer header. Request flows:read to inspect flows or flows:read flows:write to edit drafts.',
        'Sign in through the browser. Confirm the account, tenant and client. Inspect flows includes folder, tag, icon and subflow lookups and previews for mappings, documents and logs. Edit drafts also allows creating flows, editing graphs and changing draft tags.',
        'Select a preset to replace the current selection, then review each checked tool. When reconnecting, the form remembers your previous choices for this client, account and tenant.',
        'Authorize the connection. Return to MCP connections and select Refresh to see the new grant.',
      ],
      links: [mcpGuide],
    },
    {
      title: 'Change access',
      paragraphs: [
        'Select a connection, search for a tool and uncheck it. Save restrictions to block new calls, even if the agent has cached the tool list. Revoke stops all new calls for this grant.',
        'Tools require both the listed scopes and your current tenant permissions. To add tools, reconnect from the agent and approve a new grant.',
        'Access tokens last one hour. Compatible clients renew them automatically until the expiry shown for the connection, up to 30 days from approval. Revoke stops renewal too. Reconnect after 30 days, or after an hour if the client cannot refresh tokens.',
      ],
    },
  ],
} satisfies GuideArticle
