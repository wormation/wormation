import {
  WebhookAuthentication,
  WebhookProtection,
  WebhookProtectionReason,
  type WebhookEndpoint,
} from '@/gen/wormation/v1/flow_pb'

/** Relative without a public base URL on the server. Then this origin applies. */
export function webhookUrl(endpoint: Pick<WebhookEndpoint, 'url'>): string {
  return new URL(endpoint.url, window.location.origin).href
}

const authentication: Record<WebhookAuthentication, string> = {
  [WebhookAuthentication.UNSPECIFIED]: '',
  [WebhookAuthentication.NONE]: 'No authentication',
  [WebhookAuthentication.BEARER]: 'Bearer token',
  [WebhookAuthentication.BASIC]: 'Basic auth',
  [WebhookAuthentication.HEADER]: 'Header',
  [WebhookAuthentication.GITHUB_SIGNATURE]: 'GitHub signature',
  [WebhookAuthentication.LEGACY]: 'Legacy bearer secret or API token',
}

const reasons: Record<WebhookProtectionReason, string> = {
  [WebhookProtectionReason.UNSPECIFIED]: '',
  [WebhookProtectionReason.CREDENTIAL_MISSING]: 'Credential missing',
  [WebhookProtectionReason.CREDENTIAL_UNUSABLE]: 'Credential unusable',
  [WebhookProtectionReason.SIGNING_KEY_MISSING]: 'Signing key not configured',
  [WebhookProtectionReason.INVALID_CONFIGURATION]: 'Invalid configuration',
  [WebhookProtectionReason.SECRET_CHECK_FAILED]: 'Last secret check failed',
}

/** How callers sign in and what is wrong with it, without the credential name. */
export function webhookAuthentication(endpoint: WebhookEndpoint): string {
  return [
    authentication[endpoint.authentication],
    endpoint.secretManager ? 'Secret manager' : '',
    reasons[endpoint.reason],
  ].filter(Boolean).join(' · ')
}

/** Whether publishing the draft would change how callers sign in. */
export function webhookAuthenticationChanged(endpoint: WebhookEndpoint, draft: Record<string, unknown>): boolean {
  const open = endpoint.protection === WebhookProtection.OPEN
  if (open !== (draft.auth !== 'credential')) return true
  return !open && !!endpoint.credentialId && draft.credential !== endpoint.credentialId
}
