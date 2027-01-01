import { cliReference, mcpGuide, type GuideArticle } from '../topics'

export default {
  intro: 'Create narrowly scoped tokens for supported clients that need to act in the current tenant.',
  sections: [
    { title: 'Choose an API', paragraphs: ['The Available APIs cards list every way to reach this tenant with a token: the MCP server for AI agents and coding assistants, the gRPC-Web API for scripts and custom integrations, wormationctl for terminals and CI, and webhooks for systems that start flows. Select a card to see its endpoint, the scopes it typically needs and a link to its guide.'] },
    { title: 'Choose how to authenticate', paragraphs: ['Use this page for manually issued bearer tokens. Token scopes apply to every tool they allow. For browser sign-in and per-tool permissions, open Account → MCP connections instead.'] },
    { title: 'Delegate environment changes', paragraphs: ['Select environment-variables:write to let a client add, edit and remove variables in registered, unprotected environments. Even an admin’s token with this scope alone has editor limits. Reading the catalog and values requires flows:write. Protected writes require admin scope and tenant admin or owner access.'] },
    { title: 'Create and use a token', steps: ['Select Create token. Give it a name that identifies the client, such as Claude Code laptop.', 'Start from a preset (Read-only, AI agent or Trigger only) or select individual scopes. Each scope shows what it allows; grant only what the client needs.', 'Copy the token when it is shown. This page does not show the secret again. The dialog also offers an export WORMATION_API_TOKEN=… line for your shell.'] },
    { title: 'Copy a connection snippet', paragraphs: ['Pick an API and client, then select Copy. Most examples use WORMATION_API_TOKEN. If your client requires a literal token, keep its configuration private. The MCP curl example lists tools to check the token.'], links: [mcpGuide] },
    { title: 'Revoke unused access', paragraphs: ['Find the token in the Tokens table by name; the table shows its scopes, when it was last used and when it expires. Select its revoke action. Clients using a revoked token must use a replacement before they can connect again.'] },
    { title: 'Use a token in the CLI', paragraphs: ['Give wormationctl the token in WORMATION_API_TOKEN. Run whoami to verify the active tenant before searching flows or inspecting executions.'], links: [cliReference] },
  ],
} satisfies GuideArticle
