import type { Credential, CredentialField } from '@/gen/wormation/v1/credential_pb'

export function withServicePath(meta: Record<string, string>) {
  const { service_path: path, ...rest } = meta
  if (path && rest.origin) rest.origin = `${rest.origin}${path}`
  return rest
}

function effectiveBase(type: string, value: string) {
  const defaults: Record<string, string> = {
    openAiApi: 'https://api.openai.com/v1/',
    anthropicApi: 'https://api.anthropic.com/v1/',
    ollama: 'http://127.0.0.1:11434/v1/',
  }
  const fallback = defaults[type]
  if (!fallback) return value
  try {
    const url = new URL(value || fallback)
    if (type === 'ollama' && url.pathname === '/') url.pathname = '/v1/'
    if (!url.pathname.endsWith('/')) url.pathname += '/'
    return url.href
  } catch {
    return value
  }
}

export function destinationChange(saved: Credential, fields: readonly CredentialField[], values: Record<string, string>) {
  const previous = withServicePath(saved.publicMeta)
  return fields.find(field => {
    if (field.editPolicy !== 'destination') return false
    const value = values[field.name]?.trim()
    if (value === undefined) return false
    const old = previous[field.name] ?? ''
    if (saved.type.startsWith('plugin:') && field.name === 'origin') {
      try {
        const url = new URL(value)
        const path = url.pathname.replace(/\/+$/, '')
        return `${url.origin}${path}` !== old
      } catch {
        return value !== old
      }
    }
    if (field.name === 'tls') {
      const defaults: Record<string, string> = { smtp: 'starttls', ftp: 'explicit', ldap: 'ldaps' }
      const fallback = defaults[saved.type] ?? 'verify-full'
      return (value || fallback) !== (old || fallback)
    }
    if (field.name === 'tokenAuthMethod') return (value || 'post') !== (old || 'post')
    return field.name === 'baseUrl'
      ? effectiveBase(saved.type, value) !== effectiveBase(saved.type, old)
      : value !== old
  })
}
