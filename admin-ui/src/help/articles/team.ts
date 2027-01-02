import { cliReference, type GuideArticle } from '../topics'

export default {
  intro: 'Tenant administrators can manage who can access the active tenant and what each member can do.',
  sections: [
    {
      title: 'Invite a member',
      steps: [
        'Enter the address in Invite by email and choose a Role.',
        'Select Create invite and share the invitation link with that person. The link expires in seven days. They can accept it with an existing account or set up a new one.',
      ],
    },
    {
      title: 'Manage existing access',
      paragraphs: [
        'Review the members and their roles. Use the available controls to change someone’s access or remove membership. Changing the tenant’s sign-in policy requires the owner role.',
      ],
    },
    { title: 'Require SSO', paragraphs: ['Sign in with the active provider and have an owner promote that SSO account. Verify with SSO again as owner. Within ten minutes confirm Require SSO for the named tenant. This blocks password and passkey sessions, including existing ones. Use Allow password sign-in and passkeys to restore access before disabling or changing providers.'] },
    { title: 'Manage members from a terminal', paragraphs: ['Use the wormationctl user commands with an explicit tenant UUID and your local sign-in email.'], links: [cliReference] },
    {
      title: 'Review the audit log',
      paragraphs: [
        'In Audit log, check the channel beside each action to see whether it came from the Admin UI, API, CLI, MCP, a worker, or the system. Older events show Unknown. Select Export JSON to download all pages with the access channel and event details.',
        'Look for auth.password_login_failed or auth.oidc_login_failed. The target ID, when present, identifies the account someone tried to use. It does not identify who made the attempt. The JSON export includes a reason in detailsJson.',
        'Only attempts that can be assigned to this tenant appear here. Rate-limited requests and password failures without a clear tenant go to the server log.',
      ],
    },
  ],
} satisfies GuideArticle
