import { mcpGuide, type GuideArticle } from '../topics'

export default {
  intro: 'My profile shows your signed-in account and your role in the active tenant. Your role can differ between tenants.',
  sections: [
    {
      title: 'Manage your passkeys',
      steps: [
        'In a tenant that allows local sign-in, choose Add passkey. Enter a recognizable name and your current password, then choose Create passkey. Follow your browser’s prompts. You can register up to ten keys.',
        'Use Rename to change a label. This session marks the key you used to sign in. The same keys work for your other tenants that allow local sign-in.',
        'If you lose a device, sign in with your password or another key. Choose Remove, enter your password and confirm. Sessions opened with that key end immediately. Delete any remaining copy in your password manager separately.',
      ],
    },
    {
      title: 'Get approval notifications',
      steps: [
        'As an Operator or higher, open Notifications in the tenant that assigns you approvals. Manual runs appear only inside Wormation. Existing workflow messages can still arrive separately.',
        'Turn on Push notifications on this device, allow browser notifications, then choose Send test notification. On iPhone or iPad, use Add to Home Screen and launch the installed app. Signing out turns off push in this browser for all your tenants.',
        'To receive email, turn on Email me about new approvals. Enter the code sent to your account within ten minutes. Ask your administrator if a channel is unavailable.',
        'Enable reminders separately for each channel. Requests lasting more than two days can send one reminder a day before expiry, provided the first notice was accepted at least a day earlier.',
      ],
    },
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
