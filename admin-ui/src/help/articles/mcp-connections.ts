import { mcpGuide, type GuideArticle } from '../topics'

export default {
  intro: 'Give a coding agent access to selected Wormation tools under your account in this tenant.',
  sections: [
    {
      title: 'Connect an agent',
      steps: [
        'Open Client setup examples, choose your client and select a tool profile. Copy the configuration or request the displayed scopes in your client. If a profile is disabled at sign-in, request its missing scopes and reconnect.',
        'Check the account, tenant and client. Inspect flows includes lookups, previews and validation. Edit drafts adds creation, editing, tag changes and local gRPC compilation. Inspect runs can reveal sensitive data. Run and debug adds execution and run controls. Release flows can publish and change live triggers. Inspect tables reads schemas and rows.',
        'Choose a profile to replace the selection, including tools hidden by search. Review each checked tool. Reconnecting restores your previous choices for this client, account and tenant. Select a profile again to include new tools.',
        'Admin lets a tenant admin or owner select every management tool. Confirm administrative access and permanent deletion separately. Unconfirmed permissions are excluded. Uncheck tools requiring them to proceed.',
        'Authorize the connection. Return to MCP connections and select Refresh to see the new grant.',
      ],
      links: [mcpGuide],
    },
    {
      title: 'Edit environment variables',
      paragraphs: [
        'Request environment-variables:write and approve set_environment_variable to change keys in registered, unprotected environments. To inspect names and values, also request flows:write and approve list_environments and list_environment_variables.',
        'Protected changes require a tenant admin or owner and confirmed admin scope. Approve create_environment or set_environment_protection separately if you want the agent to manage environments.',
      ],
    },
    {
      title: 'Change access',
      paragraphs: [
        'Select a connection, search for a tool and uncheck it. Save restrictions to block new calls, even if the agent has cached the tool list. Revoke stops all new calls for this grant.',
        'Tools require both the listed scopes and your current tenant permissions. To add tools, reconnect from the agent and approve a new grant. To remove a scope, revoke the old grant and reconnect.',
        'Access tokens last one hour. Compatible clients renew them automatically until the expiry shown for the connection, up to 30 days from approval. Revoke stops renewal too. Reconnect after 30 days, or after an hour if the client cannot refresh tokens.',
      ],
    },
  ],
} satisfies GuideArticle
