import type { GuideArticle } from '../topics'

export default {
  intro:
    'Installation administrators can connect one OpenID Connect provider to one tenant. Drafts do not change how users sign in.',
  sections: [
    {
      title: 'Set up and test sign-in',
      steps: [
        'Copy the redirect URI into the provider. Select Set up single sign-on, Edit as draft, or Take over for deployment settings.',
        'Select the target tenant. Enter the issuer and client ID. For confidential clients, supply a secret. Taking over a deployment requires re-entering the secret.',
        'Optional group rules grant the highest matching non-owner role. Without rules the default is viewer. Existing owners retain ownership.',
        'Save draft and choose Test sign-in. Complete authentication in the new tab. Testing does not create an account or change your session.',
        'Review the verified identity, tenant and expected role. Activate in the same session within ten minutes. Saving a new draft invalidates the test.',
      ],
      figures: [
        {
          file: 'authentication.png',
          width: 768,
          height: 609,
          alt: 'Unpublished client settings with masked secret and default scopes',
          caption: 'Save the draft before testing. The live provider is unchanged.',
        },
      ],
    },
    {
      title: 'Require SSO',
      paragraphs: [
        'Sign in through the live provider with a separate identity. Have an existing owner promote the resulting account, then verify as that owner in Team. Require SSO blocks password and passkey sessions for that tenant. Restore local access before disabling or retargeting the provider.',
      ],
    },
  ],
} satisfies GuideArticle
