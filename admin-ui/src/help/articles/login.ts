import type { GuideArticle } from '../topics'

export default {
  intro: 'Sign in to your Wormation account to open the Admin UI.',
  sections: [
    { title: 'Use a passkey', paragraphs: ['If you registered a key in My profile, choose Sign in with a passkey and follow your browser’s prompts. Leave email and password empty. If you cancel or your browser does not support passkeys, use your password. For tenants that require SSO, use your organization’s sign-in provider.'] },
    { title: 'Create the first administrator', paragraphs: ['On a fresh local installation, enter your email, choose a password of at least eight characters and confirm it. Select Create administrator, then sign in using your email as your username. Keep the installation private until you finish.', 'Once any account exists, only sign-in is available. If you expected setup or lost access, contact your installation operator.'] },
    { title: 'After the quick start command', paragraphs: ['The command prints the address of your installation, usually http://127.0.0.1:8000. It works only on the computer where you ran it. On Windows, open it in your Windows browser. Run the same command again to start a stopped installation; your account and flows are kept.'] },
    { title: 'Choose a workspace', paragraphs: ['One accessible tenant opens automatically. With several, choose a tenant each time you sign in. If none are available, use single sign-on or ask an administrator to check your membership.'] },
    { title: 'Choose how to sign in', steps: ['If no tenant accepts passwords, only single sign-on is shown. For a local account, enter your email and password and select Sign in.', 'If your organization’s sign-in provider is listed, use its button and follow the prompts. You return to the page you requested after successful sign-in.'] },
    { title: 'If your session cannot be checked', paragraphs: ['If Wormation cannot reach the server when you open a page, you stay signed in. Select Try again when the connection is back, or Sign in again to start a new session.'] },
    { title: 'If you cannot sign in', paragraphs: ['Check that you are using the right account and sign-in method for this installation. Ask a team administrator to check your access, or open the invitation link they sent you if you have not joined yet.'] },
  ],
} satisfies GuideArticle
