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

const fixes: Record<WebhookProtectionReason, string> = {
  [WebhookProtectionReason.UNSPECIFIED]: '',
  [WebhookProtectionReason.CREDENTIAL_MISSING]: 'Select another credential in the trigger, then publish the flow.',
  [WebhookProtectionReason.CREDENTIAL_UNUSABLE]: 'Select a Webhook Bearer, Webhook Basic or Webhook Header credential in the trigger, then publish the flow.',
  [WebhookProtectionReason.SIGNING_KEY_MISSING]: 'Ask your administrator to add a GitHub signing key for this path to the server.',
  [WebhookProtectionReason.INVALID_CONFIGURATION]: 'The published settings cannot be read. Check the trigger, then publish the flow again.',
  [WebhookProtectionReason.SECRET_CHECK_FAILED]: 'The secret manager did not return the secret. The webhook stays protected and tries again with the next request.',
}

/** What is wrong and what to do about it. */
export function webhookProblem(endpoint: WebhookEndpoint): { title: string; fix: string } | undefined {
  const title = reasons[endpoint.reason]
  return title ? { title, fix: fixes[endpoint.reason] } : undefined
}

/** What callers need, without the credential name. */
export function webhookAccess(endpoint: WebhookEndpoint): string {
  const restricted = endpoint.allowedIps.length > 0
  return [
    restricted && endpoint.authentication === WebhookAuthentication.NONE ? '' : authentication[endpoint.authentication],
    restricted ? 'IP allowlist' : '',
    endpoint.secretManager ? 'Secret manager' : '',
  ].filter(Boolean).join(' · ')
}

/** What callers need and what is wrong with it, without the credential name. */
export function webhookAuthentication(endpoint: WebhookEndpoint): string {
  return [webhookAccess(endpoint), reasons[endpoint.reason]].filter(Boolean).join(' · ')
}

/** Splits the path into the part that all webhooks share and the part that identifies this one. */
export function webhookPath(endpoint: Pick<WebhookEndpoint, 'url'>): { prefix: string; path: string } {
  const { pathname } = new URL(webhookUrl(endpoint))
  const [, prefix = '', path = pathname] = /^(.*?\/(?:webhook\/[^/]+|hooks)\/)(.+)$/.exec(pathname) ?? []
  return { prefix, path }
}

const curlSecrets: Partial<Record<WebhookAuthentication, string>> = {
  [WebhookAuthentication.BEARER]: '-H "Authorization: Bearer $WEBHOOK_TOKEN"',
  [WebhookAuthentication.LEGACY]: '-H "Authorization: Bearer $WEBHOOK_TOKEN"',
  [WebhookAuthentication.BASIC]: '-u "$WEBHOOK_USER:$WEBHOOK_PASSWORD"',
  [WebhookAuthentication.HEADER]: '-H "$WEBHOOK_HEADER_NAME: $WEBHOOK_HEADER_VALUE"',
}

/** A command that calls the webhook, or nothing if a hand-written call cannot pass. */
export function webhookCurl(endpoint: WebhookEndpoint): string | undefined {
  if (endpoint.protection === WebhookProtection.UNAVAILABLE || !endpoint.methods.length
    || endpoint.authentication === WebhookAuthentication.GITHUB_SIGNATURE) return undefined
  const method = endpoint.methods.includes('POST') ? 'POST' : endpoint.methods[0]
  return [
    `curl ${method === 'HEAD' ? '--head' : `-X ${method}`} '${webhookUrl(endpoint).replaceAll("'", "'\\''")}'`,
    curlSecrets[endpoint.authentication],
    ...['POST', 'PUT', 'PATCH'].includes(method) ? ['-H "Content-Type: application/json"', "-d '{}'"] : [],
  ].filter(Boolean).join(' \\\n  ')
}

/** Whether publishing the draft would change how callers sign in. */
export function webhookAuthenticationChanged(endpoint: WebhookEndpoint, draft: Record<string, unknown>): boolean {
  const open = endpoint.authentication === WebhookAuthentication.NONE
  if (open !== (draft.auth !== 'credential')) return true
  return !open && !!endpoint.credentialId && draft.credential !== endpoint.credentialId
}

function addresses(value: unknown): string {
  const entries = Array.isArray(value) ? value.map(String) : typeof value === 'string' ? value.split(/[,\n]/) : []
  return [...new Set(entries.map(entry => entry.trim().toLowerCase()).filter(Boolean))].sort().join()
}

/** Whether publishing the draft would change which IP addresses may call. */
export function webhookAllowlistChanged(endpoint: WebhookEndpoint, draft: Record<string, unknown>): boolean {
  return addresses(endpoint.allowedIps) !== addresses(draft.allowedIps)
}
