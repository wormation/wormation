import { authClient } from '@/api/client'

export function supportsPasskeys(): boolean {
  return window.isSecureContext && typeof PublicKeyCredential !== 'undefined'
    && typeof PublicKeyCredential.parseCreationOptionsFromJSON === 'function'
    && typeof PublicKeyCredential.parseRequestOptionsFromJSON === 'function'
    && typeof PublicKeyCredential.prototype.toJSON === 'function'
    && !!navigator.credentials
}

function isObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object'
}

// Check the required fields before the browser decodes the WebAuthn dictionaries.
function registration(value: unknown): value is PublicKeyCredentialCreationOptionsJSON {
  return isObject(value) && typeof value.challenge === 'string'
    && isObject(value.rp) && typeof value.rp.name === 'string'
    && isObject(value.user) && typeof value.user.id === 'string'
    && typeof value.user.name === 'string' && typeof value.user.displayName === 'string'
    && Array.isArray(value.pubKeyCredParams) && value.pubKeyCredParams.every((param: unknown) =>
      isObject(param) && param.type === 'public-key' && typeof param.alg === 'number')
    && isObject(value.authenticatorSelection) && value.authenticatorSelection.residentKey === 'required'
    && value.authenticatorSelection.userVerification === 'required'
}

function serialize(credential: Credential | null): string {
  if (!(credential instanceof PublicKeyCredential)) throw new Error('No passkey selected.')
  return JSON.stringify(credential.toJSON())
}

export async function registerPasskey(name: string, password: string, signal: AbortSignal) {
  const { attemptId, optionsJson } = await authClient.beginPasskeyRegistration({ name, password }, { signal })
  const options: unknown = JSON.parse(optionsJson)
  if (!registration(options)) throw new Error('Invalid passkey registration options.')
  const publicKey = PublicKeyCredential.parseCreationOptionsFromJSON(options)
  const credentialJson = serialize(await navigator.credentials.create({ publicKey, signal }))
  await authClient.finishPasskeyRegistration({ attemptId, credentialJson }, { signal })
}

export async function passkeyLogin(signal: AbortSignal) {
  const { attemptId, optionsJson } = await authClient.beginPasskeyLogin({}, { signal })
  const options: unknown = JSON.parse(optionsJson)
  if (!isObject(options) || typeof options.challenge !== 'string' || typeof options.rpId !== 'string'
    || options.userVerification !== 'required') throw new Error('Invalid passkey sign-in options.')
  const publicKey = PublicKeyCredential.parseRequestOptionsFromJSON({
    challenge: options.challenge, rpId: options.rpId, userVerification: options.userVerification,
    timeout: typeof options.timeout === 'number' ? options.timeout : undefined,
  })
  const credentialJson = serialize(await navigator.credentials.get({ publicKey, signal }))
  const { login } = await authClient.finishPasskeyLogin({ attemptId, credentialJson }, { signal })
  if (!login?.user) throw new Error('Sign-in did not finish.')
  return login
}
