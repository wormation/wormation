<script setup lang="ts">
import ManagedSecretPicker from '@/components/ManagedSecretPicker.vue'
import type { ManagedSecret } from '@/gen/wormation/v1/credential_pb'
import { Check, Copy, KeyRound, Pencil, Plus, Trash2 } from '@lucide/vue'
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { toast } from 'vue-sonner'

import { credentialClient, errorMessage } from '@/api/client'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Table, TableBody, TableCell, TableEmpty, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import { useConfirm } from '@/composables/useConfirm'
import FlowRowMenu, { type RowAction } from '@/flow/FlowRowMenu.vue'
import { formatTime } from '@/flow/runview'
import { CredentialSecretStorage, type OAuthApp, type OAuthProviderDescriptor } from '@/gen/wormation/v1/credential_pb'
import { notifyError } from '@/lib/errorNotifications'

const confirm = useConfirm()
const apps = ref<OAuthApp[]>([])
const providers = ref<OAuthProviderDescriptor[]>([])
const oauthRedirectUri = ref('')
const loading = ref(true)
const loadError = ref('')
const copiedRedirect = ref(false)
const dialogOpen = ref(false)
const editing = ref<OAuthApp>()
const formName = ref('')
const formProvider = ref('google')
const formClientId = ref('')
const managed = ref<ManagedSecret>()
const formSecretSource = ref<'sealed' | 'external' | 'managed'>('sealed')
const formClientSecret = ref('')
const formExternalAlias = ref('')
const formError = ref('')
const saving = ref(false)
const deleting = ref(false)
let copyTimer: ReturnType<typeof setTimeout> | undefined

const providerOptions = computed(() => [
  ...providers.value.map((p) => ({ value: p.id, label: p.displayName })),
  { value: 'custom', label: 'Custom OAuth 2 provider' },
])
const sourceOptions = [
  { value: 'sealed', label: 'Stored in Wormation' },
  { value: 'managed', label: 'Secret manager' },
  { value: 'external', label: 'Deployment alias' },
]
const replacingSecrets = computed(() => editing.value?.encryptionKeyMismatch ?? false)

function providerLabel(id: string) {
  if (id === 'custom') return 'Custom OAuth 2'
  return providers.value.find((p) => p.id === id)?.displayName || id
}

function storageLabel(source: CredentialSecretStorage) {
  switch (source) {
    case CredentialSecretStorage.LOCAL: return 'Stored in Wormation'
    case CredentialSecretStorage.EXTERNAL: return 'External secret'
    case CredentialSecretStorage.MIXED: return 'Mixed'
    case CredentialSecretStorage.NONE: return 'No secret stored'
    default: return 'Unknown'
  }
}

async function load() {
  loading.value = true
  loadError.value = ''
  try {
    const [list, descriptors] = await Promise.all([
      credentialClient.listOAuthApps({}),
      credentialClient.listCredentialTypes({}),
    ])
    apps.value = list.apps
    providers.value = descriptors.oauthProviders
    oauthRedirectUri.value = descriptors.oauthRedirectUri
  } catch (err) {
    loadError.value = errorMessage(err) || 'Could not load OAuth apps.'
  } finally {
    loading.value = false
  }
}

onMounted(load)
onUnmounted(() => clearTimeout(copyTimer))

async function copyRedirectUri() {
  if (!oauthRedirectUri.value) return
  try {
    await navigator.clipboard.writeText(oauthRedirectUri.value)
    copiedRedirect.value = true
    clearTimeout(copyTimer)
    copyTimer = setTimeout(() => { copiedRedirect.value = false }, 2000)
  } catch {
    toast.error('Could not copy the callback URL.')
  }
}

function openDialog(app?: OAuthApp) {
  editing.value = app
  formName.value = app?.name ?? ''
  formProvider.value = app?.providerId ?? providers.value[0]?.id ?? 'google'
  formClientId.value = app?.clientId ?? ''
  const alias = app?.externalFields.clientSecret ?? ''
  managed.value = app?.managedFields.clientSecret
  formSecretSource.value = managed.value ? 'managed' : alias ? 'external' : 'sealed'
  formExternalAlias.value = alias
  formClientSecret.value = ''
  formError.value = ''
  dialogOpen.value = true
}

function changeSecretSource(source: string | undefined) {
  if (source !== 'sealed' && source !== 'external' && source !== 'managed') return
  formSecretSource.value = source
  formClientSecret.value = ''
  if (source === 'sealed') formExternalAlias.value = ''
}

async function submit() {
  if (saving.value) return
  saving.value = true
  formError.value = ''
  try {
    const app = editing.value
    if (formSecretSource.value === 'managed' && !managed.value) throw new Error('Choose a saved secret or check a new key first.')
    const managedFields = formSecretSource.value === 'managed' && managed.value ? {clientSecret:managed.value} : undefined
    if (app) {
      if (replacingSecrets.value) {
        await credentialClient.updateOAuthApp({
          id: app.id,
          clientSecret: formClientSecret.value,
          replaceSecretsAt: app.updatedAt,
        })
      } else {
        await credentialClient.updateOAuthApp({
          id: app.id,
          name: formName.value.trim(),
          clientSecret: formSecretSource.value === 'sealed' ? formClientSecret.value : '',
          managedFields,
          externalSecretAlias: formSecretSource.value === 'external' ? formExternalAlias.value.trim() : undefined,
        })
      }
      toast.success('OAuth app updated')
    } else {
      await credentialClient.createOAuthApp({
        providerId: formProvider.value,
        name: formName.value.trim(),
        clientId: formClientId.value.trim(),
        clientSecret: formSecretSource.value === 'sealed' ? formClientSecret.value : '',
        managedFields,
          externalSecretAlias: formSecretSource.value === 'external' ? formExternalAlias.value.trim() : undefined,
      })
      toast.success('OAuth app saved')
    }
    dialogOpen.value = false
    await load()
  } catch (err) {
    formError.value = errorMessage(err)
  } finally {
    saving.value = false
  }
}

async function remove(app: OAuthApp) {
  if (deleting.value) return
  deleting.value = true
  try {
    if (!await confirm({
      title: 'Delete this OAuth app?',
      message: `Delete “${app.name}” and its stored client secret?`,
      confirmLabel: 'Delete OAuth app',
      destructive: true,
    })) return
    await credentialClient.deleteOAuthApp({ id: app.id })
    await load()
    toast.success('OAuth app deleted')
  } catch (err) {
    notifyError('Could not delete OAuth app', { error: err })
  } finally {
    deleting.value = false
  }
}

function rowActions(app: OAuthApp): RowAction[] {
  return [
    {
      label: app.encryptionKeyMismatch ? 'Re-enter secret' : 'Edit',
      icon: app.encryptionKeyMismatch ? KeyRound : Pencil,
      run: () => openDialog(app),
    },
    {
      label: 'Delete',
      icon: Trash2,
      destructive: true,
      disabled: deleting.value || app.credentialCount > 0n,
      run: () => remove(app),
    },
  ]
}
</script>

<template>
  <section class="space-y-4 p-5">
    <header class="flex flex-wrap items-start justify-between gap-3">
      <div>
        <h1 class="text-xl font-semibold">
          OAuth apps
        </h1>
        <p class="mt-1 text-sm text-muted-foreground">
          Register an OAuth 2.0 client to reuse its ID and secret in this tenant’s OAuth 2 Authorization Code credentials.
        </p>
      </div>
      <Button @click="openDialog()">
        <Plus aria-hidden="true" /> New OAuth app
      </Button>
    </header>

    <Alert
      v-if="!loading && !oauthRedirectUri"
      variant="destructive"
    >
      <AlertDescription>
        <code>WORMATION_PUBLIC_BASE_URL</code> is not configured on the server. Configure it so OAuth callbacks can complete.
      </AlertDescription>
    </Alert>
    <div
      v-else-if="oauthRedirectUri"
      class="rounded-lg border bg-muted/25 p-3"
    >
      <label
        for="oauth-apps-redirect"
        class="text-xs font-medium text-muted-foreground"
      >OAuth callback URL (register in each provider's OAuth app settings)</label>
      <div class="mt-1.5 flex items-center gap-2">
        <Input
          id="oauth-apps-redirect"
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
    </div>

    <Alert
      v-if="loadError"
      variant="destructive"
    >
      <AlertDescription class="flex flex-wrap items-center gap-2">
        <span>{{ loadError }}</span>
        <Button
          size="sm"
          variant="outline"
          @click="load"
        >
          Retry
        </Button>
      </AlertDescription>
    </Alert>

    <Table :aria-busy="loading">
      <TableHeader>
        <TableRow>
          <TableHead>Name</TableHead>
          <TableHead>Provider</TableHead>
          <TableHead>Client ID</TableHead>
          <TableHead>Secret storage</TableHead>
          <TableHead>Credentials</TableHead>
          <TableHead>Updated</TableHead>
          <TableHead class="w-12">
            <span class="sr-only">Actions</span>
          </TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        <TableRow
          v-for="app in apps"
          :key="app.id"
        >
          <TableCell class="font-medium">
            {{ app.name }}
            <p
              v-if="app.encryptionKeyMismatch"
              class="text-xs font-normal text-destructive"
            >
              Encryption key mismatch
            </p>
          </TableCell>
          <TableCell>{{ providerLabel(app.providerId) }}</TableCell>
          <TableCell class="max-w-xs truncate font-mono text-xs">
            {{ app.clientId }}
          </TableCell>
          <TableCell>
            <Badge variant="outline">
              {{ storageLabel(app.secretStorage) }}
            </Badge>
          </TableCell>
          <TableCell class="text-muted-foreground">
            {{ app.credentialCount }} {{ app.credentialCount === 1n ? 'credential' : 'credentials' }}
          </TableCell>
          <TableCell class="text-muted-foreground">
            {{ formatTime(app.updatedAt) }}
          </TableCell>
          <TableCell class="text-right">
            <FlowRowMenu
              :label="`Actions for OAuth app ${app.name}`"
              :actions="rowActions(app)"
            />
          </TableCell>
        </TableRow>
        <TableEmpty
          v-if="!loading && !loadError && !apps.length"
          :colspan="7"
        >
          No OAuth apps configured yet. Add one to reuse it in Credentials.
        </TableEmpty>
      </TableBody>
    </Table>

    <Dialog v-model:open="dialogOpen">
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{{ replacingSecrets ? 'Re-enter OAuth app secret' : editing ? 'Edit OAuth app' : 'New OAuth app' }}</DialogTitle>
          <DialogDescription>
            Client secrets are sealed with the worker encryption key or resolved from an secret manager or deployment alias.
          </DialogDescription>
        </DialogHeader>
        <form
          class="grid gap-3"
          @submit.prevent="submit"
        >
          <Alert
            v-if="formError"
            variant="destructive"
          >
            <AlertDescription>{{ formError }}</AlertDescription>
          </Alert>
          <label
            v-if="!replacingSecrets"
            class="grid gap-1 text-sm font-medium"
          >
            Name
            <Input
              v-model="formName"
              required
              maxlength="200"
              placeholder="Google Workspace OAuth"
            />
          </label>
          <div
            v-if="!replacingSecrets"
            class="grid gap-1"
          >
            <label
              for="oauth-app-provider"
              class="text-sm font-medium"
            >Provider</label>
            <SimpleSelect
              id="oauth-app-provider"
              v-model="formProvider"
              :options="providerOptions"
              :disabled="!!editing"
            />
          </div>
          <label
            v-if="!replacingSecrets"
            class="grid gap-1 text-sm font-medium"
          >
            Client ID
            <Input
              v-model="formClientId"
              required
              autocomplete="off"
              :disabled="!!editing"
            />
          </label>
          <div class="grid gap-1 text-sm font-medium">
            <label for="oauth-app-secret">Client secret</label>
            <SimpleSelect
              v-if="!replacingSecrets"
              aria-label="Client secret source"
              :model-value="formSecretSource"
              :options="sourceOptions"
              @update:model-value="changeSecretSource"
            />
            <ManagedSecretPicker
              v-if="formSecretSource === 'managed' && !replacingSecrets"
              v-model="managed"
            />
            <Input
              v-else-if="formSecretSource === 'external' && !replacingSecrets"
              id="oauth-app-secret"
              v-model="formExternalAlias"
              required
              autocomplete="off"
              maxlength="100"
              pattern="[A-Za-z0-9_\-]+"
              placeholder="Alias configured by your deployment operator"
            />
            <Input
              v-else
              id="oauth-app-secret"
              v-model="formClientSecret"
              type="password"
              autocomplete="new-password"
              :required="!editing || replacingSecrets || !!editing.managedFields.clientSecret || !!editing.externalFields.clientSecret"
              :placeholder="editing && !replacingSecrets ? 'Leave blank to keep current secret' : undefined"
            />
          </div>
          <DialogFooter>
            <Button
              type="button"
              variant="ghost"
              :disabled="saving"
              @click="dialogOpen = false"
            >
              Cancel
            </Button>
            <Button
              type="submit"
              :disabled="saving"
            >
              {{ saving ? 'Saving…' : replacingSecrets ? 'Replace secret' : 'Save OAuth app' }}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </section>
</template>
