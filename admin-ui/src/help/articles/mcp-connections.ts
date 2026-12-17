import { mcpGuide, type GuideArticle } from '../topics'

export default {
  intro: 'Give a coding agent access to selected Wormation tools under your account in this tenant.',
  sections: [
    {
      title: 'Connect an agent',
      steps: [
        'Open Client setup examples and choose your agent, or copy the MCP URL. Use OAuth without a bearer header. Request flows:read to inspect flows or flows:read flows:write to edit drafts.',
        'Sign in through the browser. Confirm the account, tenant and client. Choose Inspect flows or Edit drafts and review each selected tool.',
        'Authorize the connection. Return to MCP connections and select Refresh to see the new grant.',
      ],
      links: [mcpGuide],
    },
    {
      title: 'Change access',
      paragraphs: [
        'Select a connection, search for a tool and uncheck it. Save restrictions to block new calls, even if the agent has cached the tool list. Revoke stops all new calls for this grant.',
        'Tools require both the listed scopes and your current tenant permissions. To add tools, reconnect from the agent and approve a new grant. Access expires after one hour.',
      ],
    },
  ],
} satisfies GuideArticle
