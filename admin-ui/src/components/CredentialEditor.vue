<script setup lang="ts">
import ManagedSecretPicker from '@/components/ManagedSecretPicker.vue'
import type { CredentialField, ManagedSecret } from '@/gen/wormation/v1/credential_pb'
import FormFieldRow from './FormFieldRow.vue'
import { Activity, Check, Copy, ExternalLink, KeyRound } from '@lucide/vue'
import { computed, onUnmounted, ref, watch } from 'vue'

import { credentialClient, errorMessage } from '@/api/client'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Textarea } from '@/components/ui/textarea'
import { Select, SelectContent, SelectGroup, SelectItem, SelectLabel, SelectSeparator, SelectTrigger, SelectValue } from '@/components/ui/select'
import { formatTime } from '@/flow/runview'
import { CredentialOAuthStatus, CredentialSecretStorage, type Credential, type CredentialPreset, type CredentialType, type OAuthApp, type SftpHostKeyApproval } from '@/gen/wormation/v1/credential_pb'
import { nodeIcon } from '@/lib/icons'
import { forgeDefaults, forgeIcon, forgeProviders } from '@/lib/forgeCredentials'
import { statusStyle } from '@/lib/status'
import { httpTestPath } from '@/lib/httpTestPath'
import { destinationChange, withServicePath } from '@/lib/credentialEdits'

import SimpleSelect from './SimpleSelect.vue'

type HostKeyApproval = Pick<SftpHostKeyApproval, 'jobId' | 'fingerprint'>
type TestStatus =
  | { kind: 'running' | 'succeeded'; title: string }
  | { kind: 'failed'; title: string; detail: string }
type AuthStatus =
  | { kind: 'running' | 'waiting' | 'succeeded'; title: string }
  | { kind: 'failed'; title: string; detail: string }

const CUSTOM_SCOPE = '__custom__'

const props = defineProps<{
  credential?: Credential
  allowedTypes?: readonly string[]
  nodeType?: string
  initialBaseUrl?: string
  lockBaseUrl?: boolean
}>()
const open = defineModel<boolean>('open', { required: true })
const emit = defineEmits<{ saved: [credential: Credential]; closeAutoFocus: [event: Event] }>()

const formRef = ref<HTMLFormElement>()
const types = ref<CredentialType[]>([])
const presets = ref<CredentialPreset[]>([])
const oauthApps = ref<OAuthApp[]>([])
const oauthRedirectUri = ref('')
const activeCredential = ref<Credential>()
const name = ref('')
const typeId = ref<string>()
const presetId = ref<string>()
const useOAuthApp = ref(false)
const oauthAppId = ref<string>()
const scopeChoice = ref<string>(CUSTOM_SCOPE)
const values = ref<Record<string, string>>({})
const managedFields = ref<Record<string, ManagedSecret | undefined>>({})
const externalFields = ref<Record<string, string>>({})
const sources = ref<Record<string, 'sealed' | 'external' | 'managed'>>({})
const dirty = ref(false)
const error = ref('')
const loading = ref(false)
const saving = ref(false)
const rechecking = ref(false)
const copiedRedirect = ref(false)
const testStatus = ref<TestStatus>()
const hostKeyPrompt = ref<HostKeyApproval>()
const authStatus = ref<AuthStatus>()
const providerUrl = ref('')
const authorizedInSession = ref(false)
let testController: AbortController | undefined
let authController: AbortController | undefined
let copyTimer: ReturnType<typeof setTimeout> | undefined
let verificationTimer: ReturnType<typeof setTimeout> | undefined

const draftPin = ref<HostKeyApproval>()
const mqttVersions = ['3.1', '3.1.1', '5.0'].map((version) => ({ value: version, label: version }))
const defaultTlsMode = computed(() => ({ smtp: 'starttls', ftp: 'explicit', ldap: 'ldaps' })[typeId.value ?? ''] ?? 'verify-full')
const tlsModes = computed(() => {
  if (typeId.value === 'smtp') {
    return [
      { value: 'starttls', label: 'STARTTLS (default)' },
      { value: 'implicit', label: 'Implicit TLS' },
    ]
  }
  if (typeId.value === 'ftp') {
    return [
      { value: 'explicit', label: 'Explicit TLS (default)' },
      { value: 'implicit', label: 'Implicit TLS' },
      { value: 'disable', label: 'None (unencrypted)' },
    ]
  }
  if (typeId.value === 'ldap') {
    return [
      { value: 'ldaps', label: 'LDAPS (default)' },
      { value: 'starttls', label: 'StartTLS' },
      { value: 'disable', label: 'None (unencrypted)' },
    ]
  }
  const verify = { value: 'verify-full', label: 'Verify certificate and hostname (default)' }
  const disable = { value: 'disable', label: 'Disable TLS (unencrypted)' }
  const encrypt = { value: 'require', label: 'Encrypt without verification' }
  if (typeId.value === 'mssql') return [verify, encrypt]
  return typeId.value === 'postgres' ? [verify, encrypt, disable] : [verify, disable]
})
const tokenAuthMethods = [
  { value: 'post', label: 'POST body (default)' },
  { value: 'basic', label: 'HTTP Basic header' },
]

const available = computed(() => types.value.filter((type) =>
  (!type.unavailable || type.type === activeCredential.value?.type)
  && (!props.allowedTypes || props.allowedTypes.includes(type.type))))
const availablePresets = computed(() => presets.value.filter((preset) =>
  !props.allowedTypes || props.allowedTypes.includes(preset.credentialType),
))
const selected = computed(() => available.value.find((type) => type.type === typeId.value))
// A consumer's picker lists its approved types, not the provider's management type.
const providerOwned = computed(() => types.value.some(type =>
  type.credentialProvider && type.type === activeCredential.value?.type))
const selectedPreset = computed(() => presets.value.find((preset) => preset.id === presetId.value))
const selectorValue = computed(() => presetId.value ? `preset:${presetId.value}` : typeId.value ? `type:${typeId.value}` : undefined)
const replacingSecrets = computed(() => activeCredential.value?.encryptionKeyMismatch ?? false)
const allowsManaged = computed(() => Boolean(selected.value?.supportsManagedFields || selected.value?.supportsExternalFields))
const sourceOptions = computed(() => [
  { value: 'sealed', label: 'Stored in Wormation' },
  ...(allowsManaged.value ? [{ value: 'managed', label: 'Secret manager' }] : []),
  ...(selected.value?.supportsExternalFields ? [{ value: 'external', label: 'Deployment alias' }] : []),
])
const webhookVerification = computed(() => activeCredential.value?.webhookVerification)
const webhookStateLabel = computed(() => {
  switch (webhookVerification.value?.state) {
    case 'pending': return 'Verifying secret with a worker…'
    case 'ready': return 'Secret verified'
    case 'unavailable': return 'Secret unavailable'
    default: return ''
  }
})
// An empty secret on update retains the existing token. Only offer public
// access when there is no saved token or secret reference to retain.
const savedMcpToken = computed(() => typeId.value === 'mcpServer' && !!activeCredential.value
  && activeCredential.value.secretStorage !== CredentialSecretStorage.NONE)
const useMcpToken = ref(false)
const mcpBearer = computed(() => savedMcpToken.value || useMcpToken.value)
const editableFields = computed(() => activeCredential.value?.editLockReason ? [] : selected.value?.fields.filter((field) => {
  if (typeId.value === 'mcpServer' && field.name === 'token' && !mcpBearer.value) return false
  return !replacingSecrets.value || field.secret
}) ?? [])
const presetFixedFieldNames = computed(() => new Set(Object.keys(selectedPreset.value?.fixedFields ?? {})))
const hasPresetScopeOptions = computed(() => Boolean(selectedPreset.value?.scopeOptions.length && !activeCredential.value))

const isOAuthCode = computed(() => !replacingSecrets.value &&
  (typeId.value === 'oauth2AuthorizationCode' || selected.value?.authorizationCode))
const matchingOAuthApps = computed(() => {
  if (!isOAuthCode.value || selected.value?.pluginPackage) return []
  const providerId = selectedPreset.value?.providerId
  return oauthApps.value.filter((app) =>
    !app.encryptionKeyMismatch && (!providerId || app.providerId === providerId),
  )
})
const usingOAuthApp = computed(() =>
  Boolean(activeCredential.value?.oauthAppId || (!activeCredential.value && isOAuthCode.value && useOAuthApp.value && oauthAppId.value)),
)
const linkedOAuthApp = computed(() => {
  const id = activeCredential.value?.oauthAppId || oauthAppId.value
  return id ? oauthApps.value.find((app) => app.id === id) : undefined
})

const primaryFields = computed(() => {
  const base = editableFields.value.filter((field) =>
    !(usingOAuthApp.value && (field.name === 'clientId' || field.name === 'clientSecret')),
  )
  if (!selectedPreset.value || replacingSecrets.value) return base
  return base.filter((field) => {
    if (presetFixedFieldNames.value.has(field.name)) return false
    if (field.name === 'tokenAuthMethod') return false
    if (field.name === 'scope' && hasPresetScopeOptions.value && scopeChoice.value !== CUSTOM_SCOPE) return false
    return true
  })
})

const touched = ref(new Set<string>())
watch([open, typeId], () => touched.value.clear())
const changedTarget = computed(() => {
  const saved = activeCredential.value
  if (saved && !replacingSecrets.value) return destinationChange(saved, editableFields.value, values.value)
  return undefined
})
const serviceUrlChanged = computed(() => selected.value?.pluginPackage && changedTarget.value?.name === 'origin')
const movingHost = computed(() => !!changedTarget.value && editableFields.value.some(f => f.name === 'fingerprint'))

function lockReason(field: CredentialField) {
  if (props.lockBaseUrl && field.name === 'baseUrl') return 'This URL belongs to the selected marketplace. Open Credentials to change it.'
  if (presetFixedFieldNames.value.has(field.name)) return 'This setting is fixed by the service preset. Use a custom credential for another value.'
  if (!activeCredential.value) return ''
  if (field.editPolicy === 'destination' && usingOAuthApp.value) return 'This connection uses a shared OAuth app. Create a separate credential to change it.'
  if (field.editPolicy === 'locked') return field.lockReason
  if (!field.secret && !['public', 'destination'].includes(field.editPolicy)) return 'Upgrade the server to edit this setting.'
  return ''
}

function needsReentry(field: CredentialField) {
  return !!changedTarget.value && field.secret && (field.required || activeCredential.value?.configuredSecrets.includes(field.name)
    || sources.value[field.name] === 'external' || sources.value[field.name] === 'managed'
    || (typeId.value === 'mqtt' && !!values.value.username?.trim()))
}

const reentryFields = computed(() => editableFields.value.filter(needsReentry))
const replacingReference = computed(() => reentryFields.value.some(({ name }) =>
  activeCredential.value?.externalFields[name] || activeCredential.value?.managedFields[name]
  || sources.value[name] === 'external' || sources.value[name] === 'managed'))

function hint(field: CredentialField) {
  if (needsReentry(field)) return `Re-enter ${field.label} to change ${changedTarget.value?.label}`
  if (field.secret && activeCredential.value && !replacingSecrets.value) return 'Leave blank to keep current value'
  if (field.placeholder) return field.placeholder
  if (field.name === 'origin' && selected.value?.pluginAnyHost) return 'https://api.example.com'
  if (field.name === 'origin' && selected.value?.pluginHosts.length) return `https://${selected.value.pluginHosts[0]}`
  return field.defaultValue || undefined
}

function required(field: CredentialField) {
  const saved = activeCredential.value
  if (typeId.value === 'mcpServer' && field.name === 'token' && useMcpToken.value) return true
  if (needsReentry(field)) return true
  if (sources.value[field.name] === 'external' || sources.value[field.name] === 'managed') return true
  if (saved?.managedFields[field.name] || saved?.externalFields[field.name]) return true
  return field.required && (!field.secret || !saved || replacingSecrets.value || !!serviceUrlChanged.value)
}

function fieldError(field: CredentialField) {
  if (!selected.value?.pluginPackage || !required(field) || !touched.value.has(field.name)) return
  const source = sources.value[field.name]
  if (serviceUrlChanged.value && field.secret && (source === 'managed' || source === 'external')) {
    return 'Choose Stored in Wormation and re-enter the secret to change the Service URL.'
  }
  if (source === 'managed') return managedFields.value[field.name] ? undefined : 'Choose a saved secret or check a new key.'
  const value = source === 'external' ? externalFields.value[field.name] : values.value[field.name] ?? field.defaultValue
  if (!value?.trim()) return field.secret && serviceUrlChanged.value
    ? 'Re-enter the secret to change the Service URL.' : `${field.label} is required.`
}

function validatePluginFields() {
  if (!selected.value?.pluginPackage) return true
  for (const field of primaryFields.value) touched.value.add(field.name)
  const first = primaryFields.value.find(fieldError)
  if (!first) return true
  document.getElementById(`credential-${first.name}`)?.focus()
  return false
}

const advancedFields = computed(() => {
  if (!selectedPreset.value || replacingSecrets.value) return []
  const primary = new Set(primaryFields.value.map((field) => field.name))
  return editableFields.value.filter((field) => {
    if (usingOAuthApp.value && (field.name === 'clientId' || field.name === 'clientSecret')) return false
    if (primary.has(field.name)) return false
    if (field.name === 'scope' && hasPresetScopeOptions.value && scopeChoice.value !== CUSTOM_SCOPE) return false
    return true
  })
})
const testing = computed(() => testStatus.value?.kind === 'running')
const authorizing = computed(() => authStatus.value?.kind === 'running' || authStatus.value?.kind === 'waiting')
const testAppearance = computed(() => testStatus.value ? statusStyle(testStatus.value.kind) : undefined)
const authAppearance = computed(() => authStatus.value ? statusStyle(authStatus.value.kind) : undefined)
const showTestButton = computed(() => Boolean(selected.value?.testable && !replacingSecrets.value && !activeCredential.value?.editLockReason))
const consentChanged = computed(() => {
  const saved = activeCredential.value
  if (!isOAuthCode.value || !saved) return false
  return !!changedTarget.value || editableFields.value.some(({ secret, name }) => {
    if (!secret) return !!selected.value?.pluginPackage && values.value[name] !== withServicePath(saved.publicMeta)[name]
    if (sources.value[name] === 'external') return saved.externalFields[name] !== externalFields.value[name]
    if (sources.value[name] === 'managed') return !managedFields.value[name]?.id || saved.managedFields[name]?.id !== managedFields.value[name]?.id
    return !!values.value[name]
  })
})
const requiresAuthBeforeTest = computed(() => {
  if (!isOAuthCode.value) return false
  if (consentChanged.value) return true
  if (authorizedInSession.value) return false
  const saved = activeCredential.value
  return !saved || (selected.value?.pluginPackage
    ? !saved.oauthAuthorizedAt : saved.oauthStatus === CredentialOAuthStatus.NOT_AUTHORIZED)
})
const savedOAuthStatusBadge = computed(() => {
  const credential = activeCredential.value
  if (!credential || !isOAuthCode.value || authStatus.value || consentChanged.value) return undefined
  switch (credential.oauthStatus) {
    case CredentialOAuthStatus.AUTHORIZED:
      return {
        label: 'Connected',
        variant: 'secondary' as const,
        detail: credential.oauthAuthorizedAt ? `Authorized ${formatTime(credential.oauthAuthorizedAt)}` : 'Authorized with automatic token refresh.',
      }
    case CredentialOAuthStatus.NOT_AUTHORIZED:
      return {
        label: 'Not connected',
        variant: 'destructive' as const,
        detail: 'Authorize this credential before using it in workflows.',
      }
    case CredentialOAuthStatus.AUTHORIZED_NO_REFRESH:
      return {
        label: 'Connected · no refresh token',
        variant: 'outline' as const,
        detail: 'No refresh token was issued. Reconnect when the access token expires.',
      }
    default:
      return undefined
  }
})
const connectButtonLabel = computed(() => {
  if (authorizing.value) return 'Connecting…'
  if (consentChanged.value) return 'Save & Connect'
  const label = selectedPreset.value?.displayName
  if (activeCredential.value) return label ? `Reconnect ${label}` : 'Reconnect'
  return label ? `Save & Connect ${label}` : 'Save & Authorize'
})

function resetTest() {
  testController?.abort()
  testController = undefined
  testStatus.value = undefined
  hostKeyPrompt.value = undefined
}

function resetAuth() {
  authController?.abort()
  authController = undefined
  authStatus.value = undefined
  providerUrl.value = ''
}

function cleanupAll() {
  resetTest()
  resetAuth()
  clearTimeout(copyTimer)
  clearTimeout(verificationTimer)
}

function pollWebhookVerification(credentialId: string, attempts = 12) {
  clearTimeout(verificationTimer)
  const tick = async () => {
    if (!open.value || activeCredential.value?.id !== credentialId || attempts <= 0) return
    attempts -= 1
    const refreshed = await refreshCredential(credentialId, false)
    if (refreshed?.webhookVerification?.state === 'pending') {
      verificationTimer = setTimeout(() => void tick(), 500)
    }
  }
  verificationTimer = setTimeout(() => void tick(), 500)
}

async function refreshCredential(id: string, notify = true): Promise<Credential | undefined> {
  try {
    const refreshed = (await credentialClient.listCredentials({})).credentials.find((item) => item.id === id)
    if (!refreshed) return undefined
    if (activeCredential.value?.id === id) activeCredential.value = refreshed
    if (notify) emit('saved', refreshed)
    return refreshed
  } catch {
    return undefined
  }
}

async function recheckWebhook() {
  const credential = activeCredential.value
  if (!credential || rechecking.value) return
  rechecking.value = true
  resetTest()
  try {
    const { jobId } = await credentialClient.recheckWebhookCredential({ id: credential.id })
    for await (const { job } of credentialClient.watchCredentialJob({ jobId }, { timeoutMs: 30_000 })) {
      if (!job) continue
      if (job.status === 'succeeded' || job.status === 'failed') break
    }
    await refreshCredential(credential.id)
  } catch (err) {
    error.value = errorMessage(err)
  } finally {
    rechecking.value = false
  }
}

onUnmounted(cleanupAll)

function applyPresetDefaults(preset: CredentialPreset) {
  presetId.value = preset.id
  typeId.value = preset.credentialType
  values.value = { ...preset.defaultFields, ...preset.fixedFields }
  externalFields.value = {}
  managedFields.value = {}
  sources.value = {}
  if (preset.scopeOptions.length) {
    const initial = preset.defaultFields.scope || preset.scopeOptions[0]?.value || ''
    scopeChoice.value = preset.scopeOptions.some((opt) => opt.value === initial) ? initial : CUSTOM_SCOPE
    values.value.scope = initial
  } else {
    scopeChoice.value = CUSTOM_SCOPE
  }
  const matching = preset.providerId
    ? oauthApps.value.filter((app) => app.providerId === preset.providerId && !app.encryptionKeyMismatch)
    : []
  if (matching.length) {
    useOAuthApp.value = true
    oauthAppId.value = matching[0]?.id
  } else {
    useOAuthApp.value = false
    oauthAppId.value = undefined
  }
}

watch(open, async (visible, _, cleanup) => {
  cleanupAll()
  draftPin.value = undefined
  copiedRedirect.value = false
  authorizedInSession.value = false
  if (!visible) {
    values.value = {}
    activeCredential.value = undefined
    return
  }
  const controller = new AbortController()
  cleanup(() => controller.abort())
  activeCredential.value = props.credential
  useMcpToken.value = false
  name.value = props.credential?.name ?? ''
  typeId.value = props.credential?.type
  presetId.value = props.credential?.publicMeta.presetId || undefined
  oauthAppId.value = props.credential?.oauthAppId || undefined
  useOAuthApp.value = Boolean(props.credential?.oauthAppId)
  values.value = withServicePath({ ...props.credential?.publicMeta })
  externalFields.value = { ...props.credential?.externalFields }
  sources.value = {}
  managedFields.value = { ...props.credential?.managedFields }
  for (const field of Object.keys(managedFields.value)) sources.value[field] = 'managed'
  for (const field of Object.keys(externalFields.value)) sources.value[field] = 'external'
  scopeChoice.value = CUSTOM_SCOPE
  dirty.value = false
  error.value = ''
  loading.value = true
  try {
    const [list, appList] = await Promise.all([
      credentialClient.listCredentialTypes({}, { signal: controller.signal }),
      credentialClient.listOAuthApps({}, { signal: controller.signal }).catch(() => ({ apps: [] as OAuthApp[] })),
    ])
    if (controller.signal.aborted) return
    types.value = list.types
    if (props.credential?.type.startsWith('plugin:')) {
      const links = props.credential.linkedPluginTypes
      const owner = available.value.find(t => t.type === props.credential?.type && t.credentialProvider)
      typeId.value = owner?.type ?? available.value.find(t => links.includes(t.type) && !t.unavailable)?.type ?? props.credential.type
    }
    presets.value = list.presets
    oauthApps.value = appList.apps
    oauthRedirectUri.value = list.oauthRedirectUri
    if (!activeCredential.value) {
      const nodePreset = props.nodeType
        ? availablePresets.value.find((preset) => preset.nodeKinds.includes(props.nodeType!))
        : undefined
      const forge = forgeProviders.find(p => props.nodeType === `integration.${p.value}` && available.value.some(t => t.type === p.type))
      if (forge) {
        typeId.value = forge.type
        values.value = forgeDefaults(forge.type, props.initialBaseUrl)
      } else if (nodePreset) {
        applyPresetDefaults(nodePreset)
      } else if (!typeId.value && available.value.length === 1) {
        typeId.value = available.value[0]?.type
        values.value = forgeDefaults(typeId.value ?? '', props.initialBaseUrl)
      }
    }
  } catch (err) {
    if (!controller.signal.aborted) error.value = errorMessage(err)
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
})

function chooseSelection(selection: string | undefined) {
  if (!selection) return
  useMcpToken.value = false
  resetTest()
  resetAuth()
  dirty.value = true
  if (selection.startsWith('preset:')) {
    const preset = presets.value.find((entry) => entry.id === selection.slice('preset:'.length))
    if (preset) {
      applyPresetDefaults(preset)
      return
    }
  }
  if (selection.startsWith('type:')) {
    presetId.value = undefined
    useOAuthApp.value = false
    oauthAppId.value = undefined
    scopeChoice.value = CUSTOM_SCOPE
    externalFields.value = {}
    managedFields.value = {}
    sources.value = {}
    typeId.value = selection.slice('type:'.length)
    values.value = forgeDefaults(typeId.value, props.initialBaseUrl)
  }
}

function toggleCustomOAuthClient(custom: boolean) {
  resetTest()
  dirty.value = true
  if (custom) {
    useOAuthApp.value = false
    oauthAppId.value = undefined
  } else if (matchingOAuthApps.value.length) {
    useOAuthApp.value = true
    oauthAppId.value = matchingOAuthApps.value[0]?.id
    delete values.value.clientId
    delete values.value.clientSecret
    delete externalFields.value.clientSecret
    delete sources.value.clientSecret
  }
}

function chooseScopeOption(choice: string | undefined) {
  if (!choice) return
  resetTest()
  dirty.value = true
  scopeChoice.value = choice
  if (choice !== CUSTOM_SCOPE) {
    values.value.scope = choice
  }
}

function changeMcpAuth(value?: string) {
  if (savedMcpToken.value || (value !== 'none' && value !== 'bearer')) return
  resetTest()
  dirty.value = true
  useMcpToken.value = value === 'bearer'
  if (!useMcpToken.value) {
    delete values.value.token
    delete sources.value.token
    delete managedFields.value.token
    delete externalFields.value.token
  }
}

function changeSource(field: string, value?: string) {
  if (value !== 'sealed' && value !== 'external' && value !== 'managed') return
  resetTest()
  dirty.value = true
  sources.value[field] = value
  values.value[field] = ''
}

function setFieldValue(field: string, value: string) {
  if (values.value[field] !== value) {
    resetTest()
    if (field === 'host' || field === 'port') draftPin.value = undefined
    dirty.value = true
  }
  values.value[field] = value
}

function setExternalAlias(field: string, value: string) {
  if (externalFields.value[field] !== value) {
    resetTest()
    dirty.value = true
  }
  externalFields.value[field] = value
}

async function copyRedirectUri() {
  if (!oauthRedirectUri.value) return
  try {
    await navigator.clipboard.writeText(oauthRedirectUri.value)
    copiedRedirect.value = true
    clearTimeout(copyTimer)
    copyTimer = setTimeout(() => { copiedRedirect.value = false }, 2000)
  } catch {
    error.value = 'Could not copy the callback URL to the clipboard.'
  }
}

function buildDraftPayload() {
  const credential = activeCredential.value
  if (typeId.value === 'mcpServer' && useMcpToken.value && !savedMcpToken.value) {
    const source = sources.value.token
    if (source !== 'managed' && !(source === 'external' ? externalFields.value.token : values.value.token)?.trim()) {
      throw new Error('Provide a bearer token or choose No authentication.')
    }
  }
  for (const field of editableFields.value) {
    if (needsReentry(field) && (sources.value[field.name] === 'external' || sources.value[field.name] === 'managed' || !values.value[field.name]?.trim())) {
      throw new Error(`Choose Stored in Wormation and re-enter ${field.label} to change ${changedTarget.value?.label}.`)
    }
  }
  const previous = withServicePath(credential?.publicMeta ?? {})
  const fields = Object.fromEntries(editableFields.value.flatMap((field) => {
    if (usingOAuthApp.value && (field.name === 'clientId' || field.name === 'clientSecret')) return []
    if (credential && (lockReason(field) || (!field.secret && previous[field.name] === values.value[field.name]))) return []
    if (sources.value[field.name] === 'external' || sources.value[field.name] === 'managed') return []
    const value = values.value[field.name]
    if (field.name === 'testPath' && !selected.value?.pluginPackage && value !== undefined) {
      return [[field.name, httpTestPath(value, values.value.origin)]]
    }
    if (credential && field.name === 'protocolVersion'
      && (value ?? '3.1.1') === (credential.publicMeta[field.name] ?? '3.1.1')) return []
    return value === undefined ? [] : [[field.name, value]]
  }))
  const references = Object.fromEntries(Object.entries(externalFields.value)
    .filter(([field, alias]) =>
      !(usingOAuthApp.value && field === 'clientSecret')
      && sources.value[field] === 'external'
      && alias !== credential?.externalFields[field],
    ))
  const bindings: Record<string, ManagedSecret> = {}
  for (const [field, source] of Object.entries(sources.value)) {
    if (source !== 'managed' || (usingOAuthApp.value && field === 'clientSecret')) continue
    const r = managedFields.value[field]
    if (!r) throw new Error('Choose a saved secret or check a new key first.')
    if (r.id !== credential?.managedFields[field]?.id || !r.id) bindings[field] = r
  }
  return { fields, externalFields: references, managedFields: bindings, expectedUpdatedAt: credential?.updatedAt, draftHostKey: draftPin.value }
}

async function persistCredential(): Promise<Credential | undefined> {
  if (!selected.value || saving.value || activeCredential.value?.editLockReason || !validatePluginFields()) return undefined
  saving.value = true
  error.value = ''
  try {
    const draft = buildDraftPayload()
    const payload = { name: name.value.trim(), ...draft }
    const credential = activeCredential.value
    const pluginTarget = selected.value.pluginPackage ? selected.value.type : undefined
    const response = credential
      ? await credentialClient.updateCredential(replacingSecrets.value
        ? { id: credential.id, pluginTarget, fields: draft.fields, replaceSecretsAt: credential.updatedAt }
        : { id: credential.id, pluginTarget, ...payload })
      : await credentialClient.createCredential({
        type: selected.value.type,
        presetId: presetId.value,
        oauthAppId: usingOAuthApp.value ? oauthAppId.value : undefined,
        ...payload,
      })
    if (!response.credential) throw new Error('The server did not return the saved credential.')
    activeCredential.value = response.credential
    values.value = withServicePath(response.credential.publicMeta)
    managedFields.value = { ...response.credential.managedFields }
    externalFields.value = { ...response.credential.externalFields }
    draftPin.value = undefined
    dirty.value = false
    emit('saved', response.credential)
    if (response.credential.webhookVerification?.state === 'pending') {
      pollWebhookVerification(response.credential.id)
    }
    return response.credential
  } catch (err) {
    error.value = errorMessage(err)
    return undefined
  } finally {
    saving.value = false
  }
}

async function testConnection(approval?: HostKeyApproval) {
  if (!selected.value || !showTestButton.value || requiresAuthBeforeTest.value || saving.value) return
  if (!validatePluginFields()) return
  resetTest()
  const request = new AbortController()
  testController = request
  const options = { signal: request.signal }
  testStatus.value = { kind: 'running', title: 'Starting connection test…' }
  try {
    let jobId: string
    const credential = activeCredential.value
    if (approval && credential && !movingHost.value) {
      jobId = (await credentialClient.testCredential({
        id: credential.id,
        sftpHostKeyApproval: approval,
      }, options)).jobId
      if (request.signal.aborted) return
      values.value.fingerprint = approval.fingerprint
      const saved = (await credentialClient.listCredentials({}, options)).credentials.find(item => item.id === credential.id)
      if (request.signal.aborted) return
      if (!saved || saved.publicMeta.fingerprint !== approval.fingerprint) throw new Error('Credential changed. Reload Credentials.')
      activeCredential.value = saved
      emit('saved', saved)
    } else {
      const payload = buildDraftPayload()
      jobId = (await credentialClient.testDraftCredential({
        type: selected.value.type,
        ...payload,
        credentialId: credential?.id,
        presetId: credential ? undefined : presetId.value,
      }, options)).jobId
      if (request.signal.aborted) return
    }
    for await (const { job } of credentialClient.watchCredentialJob({ jobId }, {
      ...options,
      timeoutMs: 90_000,
    })) {
      if (request.signal.aborted) return
      if (!job) continue
      switch (job.status) {
        case 'succeeded':
          testStatus.value = { kind: 'succeeded', title: 'Connection test passed' }
          return
        case 'failed': {
          let detail = job.error
          if (job.sftpHostKeyFingerprint) {
            hostKeyPrompt.value = { jobId: job.id, fingerprint: job.sftpHostKeyFingerprint }
            detail = 'Verify the fingerprint with your SSH server administrator before trusting this host key.'
          }
          testStatus.value = { kind: 'failed', title: 'Connection test failed', detail }
          return
        }
        default:
          testStatus.value = { kind: 'running', title: 'Waiting for the worker…' }
      }
    }
    throw new Error('The connection to the server closed before a result was received.')
  } catch (err) {
    if (!request.signal.aborted) {
      testStatus.value = { kind: 'failed', title: 'Connection test failed', detail: errorMessage(err) }
    }
  } finally {
    if (testController === request) testController = undefined
  }
}

async function saveAndAuthorize() {
  if (!selected.value || !isOAuthCode.value || saving.value || !oauthRedirectUri.value) return
  if (!activeCredential.value || dirty.value) {
    if (!formRef.value?.reportValidity()) return
    const saved = await persistCredential()
    if (!saved) return
  }
  const credential = activeCredential.value
  if (!credential) return
  resetTest()
  resetAuth()
  const request = new AbortController()
  authController = request
  const options = { signal: request.signal }
  authStatus.value = { kind: 'running', title: 'Starting authorization…' }
  try {
    const { authorizationUrl, jobId } = await credentialClient.beginOAuth({ id: credential.id }, options)
    if (request.signal.aborted) return
    providerUrl.value = authorizationUrl
    authStatus.value = { kind: 'waiting', title: 'Complete authorization in the provider window.' }
    window.open(authorizationUrl, 'wormation-oauth', 'popup,width=640,height=740')
    for await (const { job } of credentialClient.watchCredentialJob({ jobId }, {
      ...options,
      timeoutMs: 11 * 60_000,
    })) {
      if (request.signal.aborted) return
      if (!job) continue
      switch (job.status) {
        case 'awaiting_callback':
          authStatus.value = { kind: 'waiting', title: 'Complete authorization in the provider window.' }
          break
        case 'succeeded':
          authStatus.value = { kind: 'succeeded', title: 'Connected' }
          providerUrl.value = ''
          authorizedInSession.value = true
          try {
            const refreshed = (await credentialClient.listCredentials({}, options)).credentials.find((item) => item.id === credential.id)
            if (refreshed) {
              activeCredential.value = refreshed
              emit('saved', refreshed)
            } else {
              emit('saved', credential)
            }
          } catch {
            emit('saved', credential)
          }
          return
        case 'failed':
          authStatus.value = { kind: 'failed', title: 'Authorization failed', detail: job.error }
          providerUrl.value = ''
          return
        default:
          authStatus.value = { kind: 'running', title: 'Exchanging authorization code…' }
      }
    }
    throw new Error('The connection to the server closed before authorization completed.')
  } catch (err) {
    if (!request.signal.aborted) {
      providerUrl.value = ''
      authStatus.value = { kind: 'failed', title: 'Authorization failed', detail: errorMessage(err) }
    }
  } finally {
    if (authController === request) authController = undefined
  }
}

function trustAndRetest() {
  const prompt = hostKeyPrompt.value
  if (!prompt) return
  if (activeCredential.value) {
    if (movingHost.value) draftPin.value = prompt
    void testConnection(prompt)
    return
  }
  values.value.fingerprint = prompt.fingerprint
  void testConnection()
}

async function submit() {
  if (!selected.value || saving.value) return
  if (activeCredential.value && authorizedInSession.value && !dirty.value) {
    open.value = false
    return
  }
  resetTest()
  const saved = await persistCredential()
  if (saved) open.value = false
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent
      class="sm:max-w-lg"
      @close-auto-focus="emit('closeAutoFocus', $event)"
      @pointer-down-outside.prevent
    >
      <DialogHeader>
        <DialogTitle>{{ replacingSecrets ? 'Re-enter credential secrets' : activeCredential ? 'Edit credential' : 'New credential' }}</DialogTitle>
        <DialogDescription v-if="replacingSecrets">
          {{ activeCredential?.name }} was saved under a different encryption key. If the original key is unavailable,
          replace the saved secrets here. Existing flow references and connection settings stay the same.
        </DialogDescription>
        <DialogDescription v-else>
          <template v-if="typeId === 'mcpServer'">
            Enter the Streamable HTTP URL. Public servers need no authentication.
            OAuth sign-in is unavailable.
          </template>
          <template v-else>
            {{ activeCredential ? 'Leave secrets blank to keep them on the same connection.' : 'Secret values are write-only.' }}
          </template>
        </DialogDescription>
      </DialogHeader>
      <form
        ref="formRef"
        class="-mx-2 grid max-h-[65vh] grid-cols-1 gap-3 overflow-y-auto px-2 py-1"
        @invalid.capture="validatePluginFields"
        @submit.prevent="submit"
      >
        <Alert
          v-if="error"
          variant="destructive"
        >
          <AlertDescription>{{ error }}</AlertDescription>
        </Alert>
        <p
          v-if="activeCredential?.editLockReason"
          class="text-sm"
        >
          {{ activeCredential.editLockReason }}
        </p>
        <p
          v-else-if="activeCredential && !replacingSecrets"
          class="text-sm text-muted-foreground"
        >
          Saving affects everyone using this credential.
          <a
            :href="`/credentials?credential=${encodeURIComponent(activeCredential.id)}`"
            target="_blank"
            rel="noopener"
            class="underline"
          >Review flow usage</a>
        </p>
        <p
          v-if="changedTarget"
          aria-live="polite"
          class="text-sm"
        >
          {{ changedTarget.label }} changed.
          <template v-if="reentryFields.length">
            Re-enter {{ reentryFields.map(f => f.label).join(', ') }} before testing or saving.
            <template v-if="replacingReference">
              Choosing Stored in Wormation replaces the reference with a local secret. To keep external storage, create a separate credential.
            </template>
          </template>
          <template v-if="movingHost && !draftPin">
            Test the connection and verify the new host key before saving.
          </template>
          <template v-if="selected?.authorizationCode">
            Save and reconnect before testing.
          </template>
        </p>
        <p
          v-if="replacingSecrets"
          class="text-sm text-muted-foreground"
        >
          All previous secrets will be replaced. Leave optional fields blank only if they are no longer needed.
          <template v-if="typeId === 'oauth2AuthorizationCode'">
            Authorize this credential again after saving.
          </template>
        </p>
        <label
          v-if="!replacingSecrets"
          class="grid gap-1 text-sm font-medium"
        >
          Name
          <Input
            v-model="name"
            required
            maxlength="200"
            :placeholder="selectedPreset ? selectedPreset.displayName : undefined"
            :disabled="!!activeCredential?.editLockReason"
            @update:model-value="resetTest(); dirty = true"
          />
        </label>
        <div
          v-if="!replacingSecrets"
          class="grid gap-1"
        >
          <label
            for="credential-editor-type"
            class="text-sm font-medium"
          >Type</label>
          <Select
            :model-value="selectorValue"
            :disabled="loading || !!activeCredential"
            @update:model-value="chooseSelection($event as string)"
          >
            <SelectTrigger
              id="credential-editor-type"
              size="sm"
              class="w-full min-w-0"
            >
              <SelectValue
                class="min-w-0 truncate"
                placeholder="Select service or credential type…"
              />
            </SelectTrigger>
            <SelectContent>
              <SelectGroup v-if="availablePresets.length">
                <SelectLabel>Services</SelectLabel>
                <SelectItem
                  v-for="preset in availablePresets"
                  :key="preset.id"
                  :value="`preset:${preset.id}`"
                >
                  <span class="inline-flex items-center gap-2">
                    <component
                      :is="nodeIcon(preset.icon)"
                      aria-hidden="true"
                      class="size-4 shrink-0 text-muted-foreground"
                    />
                    {{ preset.displayName }}
                  </span>
                </SelectItem>
              </SelectGroup>
              <SelectSeparator v-if="availablePresets.length && available.length" />
              <SelectGroup v-if="available.some(t => t.credentialProvider)">
                <SelectLabel>Credential providers</SelectLabel>
                <SelectItem
                  v-for="type in available.filter(t => t.credentialProvider)"
                  :key="type.type"
                  :value="`type:${type.type}`"
                >
                  {{ type.displayName }}
                </SelectItem>
              </SelectGroup>
              <SelectGroup>
                <SelectLabel>Generic &amp; infrastructure</SelectLabel>
                <SelectItem
                  v-for="type in available.filter(t => !t.credentialProvider)"
                  :key="type.type"
                  :value="`type:${type.type}`"
                >
                  <span class="inline-flex items-center gap-2">
                    <component
                      :is="forgeIcon(type.type)"
                      v-if="forgeIcon(type.type)"
                      class="size-4"
                      aria-hidden="true"
                    />
                    {{ type.displayName }}
                  </span>
                </SelectItem>
              </SelectGroup>
            </SelectContent>
          </Select>
        </div>

        <p
          v-if="selected?.pluginPackage"
          class="rounded-md border bg-muted/40 px-3 py-2 text-sm"
        >
          <span
            v-if="activeCredential && activeCredential.linkedPluginTypes.length > (providerOwned ? 0 : 1)"
            class="block font-medium"
          >
            Used by {{ types.filter(t => activeCredential?.linkedPluginTypes.includes(t.type)).map(t => `${t.pluginPackage} ${t.pluginVersion}`).join(', ') }}. Edits affect all linked plugins.
          </span>
          <span
            v-if="selected.credentialProvider || providerOwned"
            class="block"
          >
            Provider-owned account. Grant each plugin access under Plugins → Manage capabilities.
          </span>
          <template v-if="selected.pluginOrigin">
            {{ selected.pluginPackage }} {{ selected.pluginVersion }} authenticates requests to
            <strong>{{ selected.pluginOrigin }}</strong>.
          </template>
          <template v-else>
            {{ selected.pluginPackage }} {{ selected.pluginVersion }} authenticates requests to the
            <strong>Service URL</strong> of this credential.
            <template v-if="selected.pluginAnyHost">
              Any public HTTPS URL is accepted.
            </template>
            <template v-else>
              Approved hosts: <strong>{{ selected.pluginHosts.join(', ') || 'none' }}</strong>.
            </template>
          </template>
          <span v-if="selected.unavailable">{{ selected.credentialProvider ? 'Approve this type in Manage credential types to edit it.' : 'Enable and approve this type in Manage capabilities to edit it.' }}</span>
        </p>
        <p
          v-if="selectedPreset?.setupHint && !replacingSecrets"
          class="rounded-md border bg-muted/40 px-3 py-2 text-xs text-muted-foreground"
        >
          {{ selectedPreset.setupHint }}
        </p>

        <div
          v-if="isOAuthCode"
          class="grid gap-1.5"
        >
          <Alert
            v-if="!oauthRedirectUri"
            variant="destructive"
          >
            <AlertDescription>
              OAuth authorization is unavailable because <code>WORMATION_PUBLIC_BASE_URL</code> is not configured on the server.
            </AlertDescription>
          </Alert>
          <div
            v-if="usingOAuthApp"
            class="grid gap-1.5 rounded-md border bg-muted/25 p-3"
          >
            <div class="flex flex-wrap items-center justify-between gap-2">
              <label
                for="credential-oauth-app"
                class="text-sm font-medium"
              >OAuth app</label>
              <Button
                v-if="!activeCredential"
                type="button"
                variant="link"
                size="sm"
                class="h-auto p-0 text-xs"
                @click="toggleCustomOAuthClient(true)"
              >
                Use custom OAuth client
              </Button>
            </div>
            <SimpleSelect
              v-if="!activeCredential && matchingOAuthApps.length > 1"
              id="credential-oauth-app"
              v-model="oauthAppId"
              :options="matchingOAuthApps.map((app) => ({ value: app.id, label: app.name }))"
            />
            <p
              v-else
              class="text-sm text-foreground"
            >
              {{ linkedOAuthApp?.name || 'Configured tenant OAuth app' }}
            </p>
            <span class="text-xs text-muted-foreground">
              Uses this tenant's pre-configured OAuth client ID and secret.
            </span>
          </div>
          <template v-else-if="oauthRedirectUri">
            <div
              v-if="!activeCredential && matchingOAuthApps.length"
              class="flex items-center justify-between gap-2 rounded-md border bg-muted/25 px-3 py-2 text-xs"
            >
              <span class="text-muted-foreground">A reusable OAuth app is configured for this tenant.</span>
              <Button
                type="button"
                variant="link"
                size="sm"
                class="h-auto p-0 text-xs"
                @click="toggleCustomOAuthClient(false)"
              >
                Use OAuth app
              </Button>
            </div>
            <p
              v-else-if="!activeCredential && selectedPreset?.providerId"
              class="text-xs text-muted-foreground"
            >
              Tip: Register a reusable app once in
              <RouterLink
                to="/admin/settings/oauth-apps"
                class="font-medium text-primary-text hover:underline"
                @click="open = false"
              >
                Admin settings → OAuth apps
              </RouterLink>
              to connect with one click next time.
            </p>
            <label
              for="credential-oauth-redirect"
              class="text-sm font-medium"
            >OAuth callback URL</label>
            <div class="flex items-center gap-2">
              <Input
                id="credential-oauth-redirect"
                :model-value="oauthRedirectUri"
                readonly
                class="font-mono text-xs"
              />
              <Button
                type="button"
                variant="outline"
                size="sm"
                @click="copyRedirectUri"
              >
                <Check
                  v-if="copiedRedirect"
                  aria-hidden="true"
                />
                <Copy
                  v-else
                  aria-hidden="true"
                />
                {{ copiedRedirect ? 'Copied' : 'Copy' }}
              </Button>
            </div>
            <span class="text-xs text-muted-foreground">
              Register this redirect URI in your OAuth provider's client settings.
            </span>
          </template>
        </div>

        <div
          v-if="hasPresetScopeOptions && selectedPreset"
          class="grid gap-1.5"
        >
          <label
            for="credential-scope-profile"
            class="text-sm font-medium"
          >Access / Scopes</label>
          <SimpleSelect
            id="credential-scope-profile"
            :model-value="scopeChoice"
            :options="[
              ...selectedPreset.scopeOptions.map((opt) => ({ value: opt.value, label: opt.label })),
              { value: CUSTOM_SCOPE, label: 'Custom scopes' },
            ]"
            @update:model-value="chooseScopeOption"
          />
          <span
            v-if="selectedPreset.scopeOptions.find((opt) => opt.value === scopeChoice)?.description"
            class="text-xs text-muted-foreground"
          >
            {{ selectedPreset.scopeOptions.find((opt) => opt.value === scopeChoice)?.description }}
          </span>
        </div>

        <FormFieldRow
          v-if="typeId === 'mcpServer' && !replacingSecrets"
          input-id="credential-mcp-auth"
          label="Authentication"
          class="text-sm font-medium"
        >
          <SimpleSelect
            id="credential-mcp-auth"
            :model-value="mcpBearer ? 'bearer' : 'none'"
            :disabled="savedMcpToken"
            :options="[{ value: 'none', label: 'No authentication' }, { value: 'bearer', label: 'Bearer token' }]"
            @update:model-value="changeMcpAuth"
          />
        </FormFieldRow>

        <FormFieldRow
          v-for="field in primaryFields"
          :key="field.name"
          v-slot="{ control }"
          :input-id="`credential-${field.name}`"
          :label="field.name === 'testPath' && !selected?.pluginPackage ? 'Test URL or path (optional)' : field.label"
          :required="!!selected?.pluginPackage && required(field)"
          :description="field.description"
          :error="fieldError(field)"
          class="text-sm font-medium"
          @leave="touched.add(field.name)"
        >
          <SimpleSelect
            v-if="field.secret && (selected?.supportsExternalFields || allowsManaged) && !replacingSecrets"
            v-bind="sources[field.name] === 'managed' ? control : undefined"
            :id="sources[field.name] === 'managed' ? `credential-${field.name}` : undefined"
            :aria-label="`${field.label} source`"
            :model-value="sources[field.name] ?? 'sealed'"
            :options="sourceOptions"
            @update:model-value="changeSource(field.name, $event)"
          />
          <ManagedSecretPicker
            v-if="sources[field.name] === 'managed' && !replacingSecrets"
            v-model="managedFields[field.name]"
            @update:model-value="resetTest(); dirty=true"
          />
          <span v-else-if="sources[field.name] === 'managed'">Secret manager · retained</span>
          <template v-else-if="sources[field.name] === 'external'">
            <Input
              v-bind="control"
              :id="`credential-${field.name}`"
              :model-value="externalFields[field.name] ?? ''"
              :disabled="replacingSecrets"
              required
              autocomplete="off"
              placeholder="Alias configured by your deployment operator"
              maxlength="100"
              pattern="[A-Za-z0-9_\-]+"
              @update:model-value="setExternalAlias(field.name, String($event))"
            />
          </template>
          <SimpleSelect
            v-else-if="field.name === 'tls'"
            :id="`credential-${field.name}`"
            :model-value="values.tls || defaultTlsMode"
            :options="tlsModes"
            :disabled="!!lockReason(field)"
            @update:model-value="setFieldValue(field.name, $event || defaultTlsMode)"
          />
          <SimpleSelect
            v-else-if="field.name === 'protocolVersion'"
            :id="`credential-${field.name}`"
            :model-value="values[field.name] ?? '3.1.1'"
            :options="mqttVersions"
            :disabled="!!lockReason(field)"
            @update:model-value="setFieldValue(field.name, $event ?? '3.1.1')"
          />
          <SimpleSelect
            v-else-if="field.name === 'tokenAuthMethod'"
            :id="`credential-${field.name}`"
            :model-value="values[field.name] || 'post'"
            :options="tokenAuthMethods"
            :disabled="!!lockReason(field)"
            @update:model-value="setFieldValue(field.name, $event ?? 'post')"
          />
          <SimpleSelect
            v-else-if="field.options.length"
            v-bind="control"
            :id="`credential-${field.name}`"
            :model-value="values[field.name] || field.defaultValue || undefined"
            :options="field.options.map(({ value, label }) => ({ value, label }))"
            :disabled="!!lockReason(field)"
            @update:model-value="setFieldValue(field.name, $event ?? '')"
          />
          <Textarea
            v-else-if="typeId === 'sshPrivateKey' && field.name === 'privateKey'"
            :id="`credential-${field.name}`"
            class="font-mono [-webkit-text-security:disc]"
            rows="5"
            spellcheck="false"
            autocomplete="off"
            :model-value="values[field.name] ?? ''"
            :required="required(field)"
            :placeholder="hint(field) || 'Paste the complete private key, including header and footer'"
            @update:model-value="setFieldValue(field.name, String($event))"
          />
          <Input
            v-else
            v-bind="control"
            :id="`credential-${field.name}`"
            :model-value="field.name === 'fingerprint' && movingHost ? draftPin?.fingerprint ?? '' : values[field.name] ?? ''"
            :type="field.secret ? 'password' : 'text'"
            :autocomplete="field.secret ? 'new-password' : 'off'"
            :required="required(field) && !(selected?.pluginPackage && field.defaultValue && values[field.name] === undefined)"
            :disabled="!!lockReason(field)"
            :placeholder="hint(field)"
            @update:model-value="setFieldValue(field.name, String($event))"
          />
          <span
            v-if="field.name === 'origin' && selected?.pluginPackage && activeCredential"
            class="text-xs font-normal text-muted-foreground"
          >
            To change the Service URL, enter the secrets again.
          </span>
          <span
            v-if="lockReason(field)"
            class="text-xs font-normal text-muted-foreground"
          >
            {{ lockReason(field) }}
          </span>
          <span
            v-if="field.name === 'fingerprint' && !activeCredential && !values[field.name]"
            class="text-xs font-normal text-muted-foreground"
          >
            Leave blank to verify and trust the server key during a connection test.
          </span>
          <span
            v-else-if="field.name === 'testPath' && !selected?.pluginPackage"
            class="text-xs font-normal text-muted-foreground"
          >
            Use a GET endpoint that requires authentication, such as {{ values.origin?.replace(/\/$/, '') || 'https://api.example.com' }}/me or /me.
            Only the path is saved. Leave blank to use {{ selectedPreset ? 'the service default' : '/' }}.
          </span>
          <span
            v-else-if="field.name === 'tls' && typeId === 'oracle'"
            class="text-xs text-muted-foreground"
          >
            {{ values.tls === 'disable' ? 'Statements and rows are readable on the network. Default port: 1521.' : 'Verified TLS uses port 2484 by default. Use a trusted direct listener. Redirects can expose sign-in traffic before the session is rejected.' }}
          </span>
          <span
            v-else-if="field.name === 'tls' && typeId === 'amqp'"
            class="text-xs font-normal text-muted-foreground"
          >
            {{ values.tls === 'disable' ? 'The password and messages travel unencrypted. Use only on a trusted network.' : 'The default port is 5671 with TLS and 5672 without.' }}
          </span>
          <span
            v-else-if="field.name === 'tls' && typeId === 'ldap'"
            class="text-xs font-normal text-muted-foreground"
          >
            {{ values.tls === 'disable' ? 'The password and results can be read in transit. Use LDAPS or StartTLS if the server supports it.' : values.tls === 'starttls' ? 'Switches to encryption before signing in. The default port is 389.' : 'Encrypted from the start. The default port is 636.' }}
          </span>
          <span
            v-else-if="field.name === 'bindDn' && typeId === 'ldap'"
            class="text-xs font-normal text-muted-foreground"
          >
            For example cn=reader,dc=example,dc=com. Active Directory also accepts reader@example.com. Leave Bind DN and Password blank for anonymous access.
          </span>
          <span
            v-else-if="field.name === 'tls' && typeId === 'ftp'"
            class="text-xs font-normal text-muted-foreground"
          >
            {{ values.tls === 'disable' ? 'The password and files can be read in transit. Use SFTP or FTPS if the server supports it.' : values.tls === 'implicit' ? 'Encrypted from the start. The default port is 990.' : 'Encrypts commands and files before signing in. The default port is 21.' }}
          </span>
          <span
            v-else-if="field.name === 'tls' && typeId === 'mqtt'"
            class="text-xs font-normal text-muted-foreground"
          >
            {{ values.tls === 'disable' ? 'Passwords and messages travel unencrypted. Use only on a trusted network.' : 'Verified TLS is the default even on port 1883. For a plain TCP listener, choose Disable TLS.' }}
          </span>
        </FormFieldRow>

        <div
          v-if="webhookVerification && webhookVerification.state !== 'local'"
          class="flex flex-wrap items-start justify-between gap-3 rounded-md border bg-muted/25 px-3 py-2 text-xs"
          role="status"
        >
          <div class="min-w-0 grid gap-1">
            <span class="font-medium">{{ webhookStateLabel }}</span>
            <span
              v-if="webhookVerification.message"
              class="wrap-anywhere text-muted-foreground"
            >
              {{ webhookVerification.message }}
            </span>
            <span
              v-if="webhookVerification.checkedAt"
              class="text-muted-foreground"
            >
              Checked {{ formatTime(webhookVerification.checkedAt) }}
            </span>
          </div>
          <Button
            type="button"
            variant="outline"
            size="sm"
            :disabled="rechecking"
            @click="recheckWebhook"
          >
            <Activity
              v-if="rechecking"
              aria-hidden="true"
              class="motion-safe:animate-spin"
            />
            {{ rechecking ? 'Checking…' : 'Recheck' }}
          </Button>
        </div>

        <details
          v-if="advancedFields.length"
          class="rounded-md border px-3 py-2"
        >
          <summary class="cursor-pointer text-xs font-medium text-muted-foreground">
            Advanced connection settings
          </summary>
          <div class="mt-3 grid gap-3">
            <div
              v-for="field in advancedFields"
              :key="field.name"
              class="grid gap-1 text-sm font-medium"
            >
              <label :for="`credential-${field.name}`">{{ field.label }}</label>
              <SimpleSelect
                v-if="field.name === 'tokenAuthMethod'"
                :id="`credential-${field.name}`"
                :model-value="values[field.name] || 'post'"
                :options="tokenAuthMethods"
                :disabled="!!lockReason(field)"
                @update:model-value="setFieldValue(field.name, $event ?? 'post')"
              />
              <Input
                v-else
                :id="`credential-${field.name}`"
                :model-value="values[field.name] ?? ''"
                type="text"
                autocomplete="off"
                :required="field.required && !activeCredential"
                :disabled="!!lockReason(field)"
                @update:model-value="setFieldValue(field.name, String($event))"
              />
              <span
                v-if="lockReason(field)"
                class="text-xs font-normal text-muted-foreground"
              >{{ lockReason(field) }}</span>
            </div>
          </div>
        </details>

        <div
          v-if="savedOAuthStatusBadge"
          class="flex flex-wrap items-center gap-2 rounded-md border bg-muted/25 px-3 py-2 text-xs"
        >
          <Badge :variant="savedOAuthStatusBadge.variant">
            {{ savedOAuthStatusBadge.label }}
          </Badge>
          <span class="text-muted-foreground">{{ savedOAuthStatusBadge.detail }}</span>
        </div>

        <div
          v-if="authStatus && authAppearance"
          role="status"
          class="flex items-start gap-3 rounded-lg border border-current/20 p-3 text-sm"
          :class="authAppearance.badge"
        >
          <component
            :is="authAppearance.icon"
            aria-hidden="true"
            class="size-5 shrink-0"
            :class="[authAppearance.color, { 'motion-safe:animate-spin': authAppearance.spin }]"
          />
          <div class="min-w-0 flex-1 text-foreground">
            <p class="font-semibold">
              {{ authStatus.title }}
            </p>
            <p
              v-if="authStatus.kind === 'failed' && authStatus.detail"
              class="mt-1 wrap-anywhere"
            >
              {{ authStatus.detail }}
            </p>
            <Button
              v-if="providerUrl"
              as="a"
              size="sm"
              variant="outline"
              class="mt-2"
              :href="providerUrl"
              target="_blank"
              rel="noopener noreferrer"
            >
              <ExternalLink aria-hidden="true" /> Open provider
            </Button>
          </div>
        </div>

        <p
          v-if="requiresAuthBeforeTest && !authStatus"
          class="text-xs text-muted-foreground"
        >
          Connect and authorize this credential before testing its connection.
        </p>

        <div
          v-if="testStatus && testAppearance"
          role="status"
          class="flex items-start gap-3 rounded-lg border border-current/20 p-3 text-sm"
          :class="testAppearance.badge"
        >
          <component
            :is="testAppearance.icon"
            aria-hidden="true"
            class="size-5 shrink-0"
            :class="[testAppearance.color, { 'motion-safe:animate-spin': testAppearance.spin }]"
          />
          <div class="min-w-0 flex-1 text-foreground">
            <p class="font-semibold">
              {{ testStatus.title }}
            </p>
            <p
              v-if="testStatus.kind === 'failed' && testStatus.detail"
              class="mt-1 wrap-anywhere"
            >
              {{ testStatus.detail }}
            </p>
            <dl
              v-if="hostKeyPrompt"
              class="mt-2 grid gap-1 rounded-md border bg-background/80 p-2.5 text-xs"
            >
              <dt class="font-medium">
                Host
              </dt>
              <dd class="break-all">
                {{ values.host }} (port {{ values.port || '22' }})
              </dd>
              <dt class="mt-1 font-medium">
                SHA256 fingerprint
              </dt>
              <dd class="font-mono break-all">
                {{ hostKeyPrompt.fingerprint }}
              </dd>
            </dl>
            <Button
              v-if="hostKeyPrompt"
              type="button"
              size="sm"
              class="mt-2"
              :disabled="testing || saving"
              @click="trustAndRetest"
            >
              {{ activeCredential ? 'Trust host key and retest' : 'Use fingerprint and retest' }}
            </Button>
          </div>
        </div>

        <DialogFooter class="flex-wrap gap-2">
          <Button
            v-if="showTestButton"
            type="button"
            variant="outline"
            class="sm:me-auto"
            :disabled="!selected || loading || saving || testing || authorizing || requiresAuthBeforeTest"
            @click="testConnection()"
          >
            <Activity aria-hidden="true" />
            {{ testing ? 'Testing…' : 'Test connection' }}
          </Button>
          <Button
            v-if="isOAuthCode"
            type="button"
            :variant="authorizedInSession ? 'outline' : 'default'"
            :disabled="!selected || loading || saving || authorizing || !oauthRedirectUri"
            @click="saveAndAuthorize"
          >
            <KeyRound aria-hidden="true" />
            {{ connectButtonLabel }}
          </Button>
          <Button
            type="button"
            variant="ghost"
            :disabled="saving"
            @click="open = false"
          >
            {{ authorizedInSession && !dirty ? 'Close' : 'Cancel' }}
          </Button>
          <Button
            type="submit"
            :variant="isOAuthCode && !authorizedInSession ? 'outline' : 'default'"
            :disabled="!selected || selected.unavailable || loading || saving || authorizing || !!activeCredential?.editLockReason"
          >
            {{ saving ? 'Saving…' : replacingSecrets ? 'Replace secrets' : authorizedInSession && !dirty ? 'Done' : 'Save credential' }}
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
