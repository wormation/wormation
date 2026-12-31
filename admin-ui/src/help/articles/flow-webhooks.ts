import type { GuideArticle } from '../topics'

export default {
  intro: 'In Flows, select Overview and open Webhooks to see every URL that starts a published, active flow in the current tenant, and whether callers must authenticate.',
  sections: [
    {
      id: 'protection',
      title: 'Check the protection',
      paragraphs: [
        'Open means that anyone who knows the URL can start the flow. Protected means that callers need a valid secret, token or signature, or an allowed IP address. Unavailable means that authentication is required but no request can pass, for example because the credential was deleted.',
        'Webhooks are grouped by protection. Each row shows the path, the flow it starts, how callers sign in and which IP addresses may call. If there are more than three addresses, open the details to see them all.',
        'If something is wrong, the row names the problem and how to fix it.',
        'The list shows the published settings. Changes in a draft appear after you publish the flow.',
        'Last secret check failed means that Wormation could not read the secret from the secret manager. The webhook stays protected and tries again with the next request.',
      ],
    },
    {
      id: 'find',
      title: 'Find a webhook',
      steps: [
        'Search by path or flow name, or filter by Open, Protected or Unavailable. Open webhooks come first.',
        'Select the copy button to copy the full URL.',
        'Select the flow name to open its trigger in the editor. Editors and higher roles can also open the credential.',
      ],
    },
    {
      id: 'call',
      title: 'Call a webhook',
      steps: [
        'Select the arrow at the end of a row to open its details.',
        'Copy the cURL command. If callers must sign in, set its variables to the values from the credential.',
        'Run the command. It starts the published flow, so the run counts as a production execution.',
        'With the Operator role or higher, select Show executions to see the result.',
      ],
    },
    {
      id: 'protect',
      title: 'Protect an open webhook',
      steps: [
        'Select the flow name to open the Webhook node.',
        'Set Authentication to use a credential and choose a Webhook Bearer, Webhook Basic or Webhook Header credential.',
        'Publish the flow, then select Refresh on Webhooks. The state changes to Protected.',
      ],
    },
    {
      id: 'allowed-ips',
      title: 'Limit callers by IP address',
      steps: [
        'Select the flow name to open the Webhook node.',
        'In Allowed IP addresses, enter one address or range per line, for example 203.0.113.10, 203.0.113.0/24 or 203.0.113.10-203.0.113.20. Leave the field empty to allow all addresses.',
        'Publish the flow, then select Refresh on Webhooks. Callers from other addresses receive a 403 response.',
        'If allowed callers are rejected behind a reverse proxy, ask your administrator to check the trusted proxies of the server.',
      ],
    },
    {
      id: 'not-listed',
      title: 'What is not listed',
      paragraphs: ['The list omits inactive flows, temporary test URLs, plugin callbacks and MCP workflow endpoints. The older /hooks/ URL appears for flows with their own legacy secret. API tokens that can start runs reach any active flow through it.'],
    },
  ],
} satisfies GuideArticle
