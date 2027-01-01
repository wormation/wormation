import type { GuideArticle } from '../topics'

export default {
  intro: 'Store connection details a workflow can use without putting passwords or tokens into its definition.',
  sections: [
    { title: 'Edit a connection from a node', paragraphs: ['Administrators can open the same editor with the pencil beside a connection. Confirm the destination before entering secrets. Changing a plugin Service URL requires re-entering the secret. Review linked accounts before saving. Cancel returns to the original selection.'] },
    { title: 'Test a private plugin connection', paragraphs: ['If the worker reports a restricted IP range, ask an installation administrator to check the tenant’s allowlist under Admin settings → Network access.'] },
    { title: 'Change a saved connection', paragraphs: [
      'Choose Edit and review Flow usage. Saving affects all references, including published flows. To move only some flows, create a separate credential.',
      'For an OpenAI-compatible API, edit Base URL, including its path. Clear it to restore https://api.openai.com/v1/. Re-enter the API key for the new endpoint. Changing only the name, model or rates keeps the key.',
      'Changes to the destination or transport require all saved secrets again. Stored in Wormation replaces external references on save. To keep a secret manager or deployment alias, create a separate credential. Anonymous connections need no key.',
      'Test connection sends a real request. Cancel discards unsaved edits. For SSH and SFTP verify the new fingerprint independently. For OAuth, save and reconnect before testing. Existing service presets and shared apps control some fields.',
    ] },
    { title: 'Create a standalone provider account', steps: [
      'Have an administrator install the credential provider and approve its types and destinations under Admin settings → Plugins → Manage credential types.',
      'Choose New credential. Under Credential providers, select the type with the provider name and version. Enter the connection details and save. You can do this before installing any consuming plugins.',
      'Grant access separately for each consumer in Plugins → Manage capabilities → Reuse existing credentials. Editing an account changes it for every linked plugin. Removing a plugin leaves the provider account available.',
    ] },
    { title: 'Connect Google services', paragraphs: [
      'Install Calendar, Drive or YouTube 0.2.0, or Sheets or Gmail 0.3.0, and approve the plugin’s credential and hosts. Create the credential from the node or under Plugin credentials. Register a Google client once in Admin settings → OAuth apps and select Use OAuth app, or enter your client details. Authorize each service separately.',
      'Calendar and Sheets default to Read only. Choose Read and write for Calendar changes or to append rows in Sheets. Gmail offers Read only, Send only, or Read and send. Drive requests file access and YouTube reads liked videos.',
      'Connected shows the stored authorization. Wormation refreshes expiring tokens when used. If Google rejects refresh or no refresh token was issued, an administrator can check the OAuth app and reconnect the same credential.',
      'The shared Google provider is retired. You can edit and reconnect existing accounts. Keep their versions and links for pinned flows. Revoked links cannot be recreated. To migrate or change permissions, authorize a new service credential and select it in a draft.',
      'Reconnect an event-only Calendar development account to enable calendar search.',
    ] },
    {
      title: 'Test an HTTP Request credential',
      steps: [
        'Set Allowed origin to the scheme, host and optional port, for example https://api.example.com. After changing it, check the URLs in HTTP Request nodes. They must match the new origin.',
        'In Test URL or path, enter https://api.example.com/me or /me. Choose a GET endpoint that requires authentication. Omit query strings and fragments. Only the path is saved.',
        'Select Test connection. For OAuth 2 Authorization Code, authorize the account first. If a self-hosted service rejects the sign-in, check the client ID, the secret and the Service URL. If it has no token endpoint, check the Service URL and its path.',
      ],
    },
    {
      title: 'Connect with OAuth 1.0a',
      steps: [
        'If the plugin offers an OAuth 1.0a credential, enter the consumer key, consumer secret, access token and access token secret from the service. In Magento, activate the integration under System → Integrations to see all four values.',
        'Keep the recommended signature method HMAC-SHA256. Choose HMAC-SHA1 only if an older service requires it.',
        'If the test reports HTTP 400 or 401, check the four values, the signature method and whether the integration is active. Also check the clocks of the worker and the service, and whether a proxy changes the scheme, host or path.',
        'To change the service URL or the consumer key, enter all three secrets again.',
      ],
    },
    { title: 'Create a plugin credential', steps: ['Choose the service marked with its plugin package and version. Check the HTTPS destination before entering the requested fields. A public field such as a username is visible to users who can read the credential.', 'Choose Test connection if the plugin offers a test endpoint. Save the credential and select it on a matching node. To rotate a secret, edit the credential; blank secrets keep their current values.', 'If the type is unavailable, ask an administrator to enable that version and approve its host and credential type. Compatible versions can use the same account through Plugins → Manage capabilities → Reuse existing credentials. Rotation affects every linked version.'] },
    {
      title: 'Connect GitHub, GitLab or Forgejo',
      steps: [
        'Choose GitHub API, GitLab API or Forgejo API. Enter https://api.github.com for GitHub.com, https://gitlab.com for GitLab.com, or your HTTPS installation URL for GitLab or Forgejo. Include any deployment subpath but omit /api/v4 or /api/v1.',
        'Enter an access token and test the connection. Testing reads the current user. Grant access to the repositories you need. Use a separate read-only credential for discovery when a workflow also needs write access.',
        'Select the saved credential in the matching node or in Admin settings → Plugins → More → Community marketplace → Instances. You can also create with + or edit with the pencil in either place. Changing a shared token affects all its users.',
      ],
    },
    {
      title: 'Choose a TLS mode',
      paragraphs: [
        'PostgreSQL, MySQL, Microsoft SQL Server, Oracle Database, Redis/Valkey, Kafka, MQTT and RabbitMQ default to verifying the server certificate and hostname (verify-full). Disable TLS (disable) uses an unencrypted connection and is not available for Microsoft SQL Server. PostgreSQL and Microsoft SQL Server offer Encrypt without verification (require), which requires TLS but does not check the server’s identity.',
        'Oracle Database is a local preview. Ask the administrator to enable WORMATION_ENABLE_ORACLE_PREVIEW=true on the worker. Use only a trusted direct listener. Redirects can expose sign-in traffic before the worker rejects a downgrade to TCP.',
        'Enter the Oracle listener host, username, password and service name such as FREEPDB1. Leave Port blank for verified TLS on 2484. Disable TLS uses 1521 by default and exposes statements and rows on the network. Native Network Encryption, client wallets and SID connections are unsupported. Choose Test connection before saving.',
        'SMTP uses STARTTLS by default (port 587). Choose Implicit TLS if your server expects encryption from the start of the connection (port 465). An explicit port overrides these defaults.',
        'FTP / FTPS uses Explicit TLS by default (port 21). Choose Implicit TLS for older servers that encrypt from the start (port 990). None sends the password and files unencrypted.',
        'LDAP uses LDAPS by default (port 636). Choose StartTLS for servers that switch to encryption on port 389. None sends the password and results unencrypted.',
        'To change TLS mode on a saved MQTT, PostgreSQL, Oracle Database or Microsoft SQL Server credential, choose Stored in Wormation and re-enter the password before testing or saving. Anonymous MQTT connections need no password. To keep an external or managed password source, create a new credential.',
        'For a plain MQTT listener on port 1883, choose Disable TLS (unencrypted) only on a trusted network. Check the host and port. Select Test connection, then Save credential. Every linked flow uses the new mode on its next connection.',
      ],
    },
    {
      title: 'Find credentials and the flows that use them',
      steps: [
        'Type folders start collapsed. Expand a folder to see its credentials and column headings, or choose Flat list to see credentials together. Searching or filtering opens folders with matching credentials.',
        'Select a count in Flow usage to see the linked flows. Draft and published labels tell you where the credential is referenced. A published flow can still use a credential after you remove it from the draft. Archived flows and package members also appear.',
        'Choose No flow references in the flow usage filter to find credentials without a saved flow reference. This filter does not check other uses, such as the assistant.',
      ],
    },
    {
      title: 'Check where secrets are stored',
      paragraphs: [
        'Secret storage shows Stored in Wormation for encrypted values kept in the platform, External secret for values fetched via a secret manager or deployment alias, and Mixed when a credential uses both. No secret stored means the credential has neither.',
        'The label describes where secrets are kept, regardless of whether they can be read or the connection works. Use the secret storage filter to find credentials with a particular storage source.',
        'OAuth 2 Authorization Code credentials also display a connection badge (Connected, Not connected, or Connected · no refresh token) in Credentials, inside the credential editor, and in node credential pickers.',
      ],
    },
    { title: 'Use a secret manager', paragraphs: ['For an eligible secret field choose Secret manager. Select an approved label or connect a manager inline. Use vault, item and field IDs for 1Password Connect or a relative path and key for OpenBao and Vault. Check & use verifies access without showing the value. Save to make the reference reusable. Deployment alias remains available for operator-managed files, except on incoming webhook credentials.'] },
    { title: 'Use a secret manager with incoming webhooks', paragraphs: [
      'Webhook Bearer, Webhook Basic and Webhook Header can use a secret-manager reference for their secret field. A worker checks the value and the server stores only a verifier. Username and header name stay in Wormation.',
      'After rotating the value upstream, the next request refreshes the verifier automatically, or select Recheck. The previous value stops working within about ten seconds. If no worker can verify the secret, incoming requests return 503 and the credential shows Secret unavailable. Switch to Stored in Wormation to roll back.',
    ] },
    { title: 'Create a credential', steps: [
      'Select New credential. Under Plugin credentials, choose an approved service. Shared connections such as Adobe Commerce appear under Credential providers. For HTTP, databases and Marketplace API credentials, choose Generic & infrastructure.',
      'Enter a recognizable name and the required fields. For OAuth 2, register the displayed callback URL with the provider and select Save & Authorize.',
      'If available, select Test connection to verify the settings on a worker before closing the dialog.',
    ] },
    { title: 'Use an existing service credential', paragraphs: [
      'You can still edit credentials created from older service presets. When moving a flow to a plugin, choose the account required by the plugin or create one from the node. Wormation keeps the old credential separate and does not copy its secrets.',
    ] },
    { title: 'Update or remove a credential', paragraphs: ['Administrators can use the credential’s actions menu to edit, test, authorize, or delete it, depending on the credential type. Before removing it, check where it is used and switch those flows to a replacement. Credentials belong to the current tenant. Look up non-secret workflow variables under Variables.', 'After a plugin upgrade, choose Move to and the new version in the actions menu. The account keeps its secrets and authorization, and nodes on the previous version keep working. If the version cannot use the account yet, choose Allow and approve it in Plugins → Manage capabilities first.', 'Review credential in the plugin removal dialog opens the saved account here, even if its version is disabled. Zero flows does not release the dependency. To keep an embedded account, return to Plugins and approve reuse on another compatible version. A provider still owns its shared accounts.'] },
  ],
} satisfies GuideArticle
