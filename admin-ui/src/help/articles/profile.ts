import { mcpGuide, type GuideArticle } from '../topics'

export default {
  intro: 'My profile shows your signed-in account and your role in the active tenant. Your role can differ between tenants.',
  sections: [
    {
      title: 'Connect a coding agent',
      steps: [
        'Under MCP server URL, select Copy URL. If copying is blocked, select the address and copy it manually. If no address is configured, ask your administrator to set WORMATION_PUBLIC_BASE_URL.',
        'Paste the address into your agent as a remote MCP server. Review the tenant and requested tools in the browser before authorizing access.',
        'Open MCP connections to review or revoke access. Switching tenants does not move an existing connection.',
      ],
      links: [mcpGuide],
    },
    {
      title: 'Personal settings',
      paragraphs: ['Choose Appearance and select Save changes to keep your theme in this browser. Open API tokens to manage tokens for the active tenant.'],
    },
  ],
} satisfies GuideArticle
