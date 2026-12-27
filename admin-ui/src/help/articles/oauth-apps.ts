import type { GuideArticle } from '../topics'

export default {
  intro: 'Register reusable OAuth 2.0 clients for generic OAuth 2 Authorization Code credentials in your tenant. Plugins and credential providers define their own connections.',
  sections: [
    {
      title: 'Add a reusable OAuth app',
      steps: [
        'Copy the OAuth callback URL shown at the top of the page and register it as an authorized redirect URI in your provider’s developer console (such as Google Cloud Console or GitHub Developer Settings).',
        'Select New OAuth app, choose the provider, enter a recognizable name, and paste the Client ID and Client secret (or choose Secret manager to select a KV v2 key, or Deployment alias for an operator-managed file).',
        'Save the OAuth app. In Credentials or the Flow editor, choose OAuth 2 Authorization Code and select Use OAuth app. Check the client, enter the provider’s endpoints and scopes, then select Save & Authorize.',
      ],
    },
    {
      title: 'Rotate or remove an OAuth app',
      paragraphs: [
        'Updating the client secret on an OAuth app applies immediately to future authorizations and token refreshes for every credential linked to it. An OAuth app cannot be deleted while credentials still reference it.',
      ],
    },
  ],
} satisfies GuideArticle
