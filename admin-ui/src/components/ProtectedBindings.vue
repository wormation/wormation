<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { errorMessage, pluginClient } from '@/api/client'
import { useConfirm } from '@/composables/useConfirm'
import { useFlowStore } from '@/stores/flows'
import type { PluginVersion, ProtectedBinding } from '@/gen/wormation/v1/plugin_pb'
import CredentialPicker from './CredentialPicker.vue'
import SimpleSelect from './SimpleSelect.vue'
import { Button } from './ui/button'
import { Input } from './ui/input'

const props = defineProps<{ plugin: Pick<PluginVersion, 'installation' | 'kinds' | 'enabled' | 'allowCredential'> }>()
const flows = useFlowStore()
const confirm = useConfirm()
const open = ref(false)
const busy = ref(false)
const error = ref('')
const bindings = ref<ProtectedBinding[]>([])
const selected = ref<string>()
const credential = ref<string>()
const source = ref<string>()
const baseUrl = ref('')
const owner = ref('')
const repo = ref('')
const account = ref('')
const name = ref('')
const scopes = ref('read:user')
const page = ref(0)
const limit = ref(0)
const email = ref('')
const endpoint = ref('')
const challenge = ref<string>()
const profiles = computed(() => props.plugin.kinds.flatMap(value => {
  const descriptor = flows.typeMap.get(value)
  if (!descriptor) return []
  try {
    const schema: unknown = JSON.parse(descriptor.configSchemaJson)
    if (schema && typeof schema === 'object' && 'protectedHttp' in schema) {
      const actions: unknown[] = Array.isArray(schema.protectedHttp) ? schema.protectedHttp : [schema.protectedHttp]
      return actions.flatMap(action => typeof action === 'string'
        ? [{ value: `${value}/${action}`, kind: value, label: `${descriptor.displayName} · ${action}`, action }] : [])
    }
  } catch { return [] }
  return []
}))
const profile = computed(() => profiles.value.find(p => p.value === selected.value))
const action = computed(() => profile.value?.action ?? '')
const matches = (pattern: RegExp) => computed(() => pattern.test(action.value))
const needsInput = matches(/Secret$|^exchange$|(?:Create|Edit)(?:Git)?Hook$|^admin(?:Create|Edit)User$|^repo(?:AddPushMirror|Migrate)$|^userVerifyGPGKey$/)
const gpg = matches(/^(getVerificationToken|userVerifyGPGKey)$/)
const federation = matches(/^activitypub/)
const subject = matches(/^activitypub(Person|Repository)/)
const activity = matches(/^activitypubPersonActivity/)
const runner = matches(/^declare/)
const usesRepo = matches(/^repo|Repo(?:Secret|Runner)$/)
const usesOrg = matches(/^org|Org(?:Secret|Runner)$/)
const token = matches(/^(userCreateToken|adminCreateUserAccessToken)$/)
const usesAccount = matches(/^(userCreateToken|userGetTokens|adminListUserAccessTokens|adminCreateUserAccessToken|adminCreateUser|adminEditUser|repoMigrate|repoAddPushMirror|userUpdateOAuth2Application)$/)
const needsName = matches(/Secret$|Runner$|RegistrationToken$|(?:Get|Edit)(?:Git)?Hook$|ByRemoteName$|OAuth2Application$|^verifyOAuthClient$/)
const paged = matches(/Tokens$|ListHooks$|ListPushMirrors$/)
const remote = matches(/(?:Create|Edit)Hook$|^repo(?:Migrate|AddPushMirror)$|OAuth2Application$/)
const capture = matches(/^register|^enroll|RegistrationToken$|^exchange$|^userCreateToken$|^adminCreateUserAccessToken$|OAuth2Application$|^getVerificationToken$/)
const authType = computed(() => {
  if (['userCreateToken', 'userGetTokens', 'exchange'].includes(action.value)) return 'httpBasic'
  if (runner.value) return 'forgejoRunner'
  if (federation.value) return 'forgejoActor'
  if (action.value === 'getActionsRun') return 'forgejoJob'
  if (action.value === 'verifyOAuthClient') return 'forgejoOAuthClient'
  if (action.value.startsWith('enroll')) return 'forgejoRegistration'
  return 'forgejoApi'
})
const effect = computed(() => {
  if (action.value === 'activitypubPersonInbox') return 'Sign a Follow request as the selected actor and send it to this user.'
  if (action.value === 'activitypubRepositoryInbox') return 'Sign a Like request as the selected actor to star this repository.'
  if (action.value === 'activitypubInstanceActorInbox') return 'Sign an Announce request for the receiving instance actor. Forgejo acknowledges it without further action.'
  if (federation.value) return 'Sign this read as the selected actor. Return public identifiers only.'
  if (action.value === 'getActionsRun') return 'Read only the current run ID. Access expires 15 minutes after the connection was created.'
  if (action.value === 'getVerificationToken') return 'Seal the current challenge for this account and key ID. Sign the challenge separately outside Wormation.'
  if (action.value === 'userVerifyGPGKey') return 'Compare the protected proof with the sealed challenge and submit the detached signature to Forgejo.'
  if (action.value === 'verifyOAuthClient') return 'Check client authentication using a fixed inactive token at the introspection endpoint.'
  if (action.value.endsWith('OAuth2Application')) return 'Save a confidential client with one redirect URI. Updating the client may rotate its secret.'
  if (action.value === 'repoEditGitHook') return 'Replace the server-side Git hook script. Only approve trusted code.'
  if (/^admin(Create|Edit)User$/.test(action.value)) return 'Set an account password and require a change at login.'
  if (action.value === 'repoMigrate') return 'Import a private repository from this source.'
  if (action.value === 'repoAddPushMirror') return 'Configure recurring pushes to this remote.'
  if (remote.value) return 'Save a disabled webhook with a protected secret.'
  if (capture.value) return 'Issue and store one new credential.'
  if (needsInput.value) return 'Create or replace the named secret.'
  if (runner.value) return 'Declare this runner with version wormation and clear its labels.'
  return 'Read public metadata only.'
})
const prefix = computed(() => `protected-${props.plugin.installation}`)
watch(selected, () => {
  credential.value = source.value = challenge.value = undefined
  owner.value = repo.value = account.value = name.value = baseUrl.value = ''
  scopes.value = 'read:user'
  page.value = limit.value = 0
  email.value = endpoint.value = ''
})

async function refresh(change?: () => Promise<unknown>) {
  busy.value = true
  error.value = ''
  try {
    if (change) {
      await change()
      await flows.loadNodeTypes(true)
    }
    bindings.value = (await pluginClient.listProtectedBindings({ installation: props.plugin.installation })).bindings
  } catch (reason) { error.value = errorMessage(reason) }
  finally { busy.value = false }
}
watch(open, value => { if (value) void refresh() })

async function approve() {
  if (!profile.value || !credential.value) return
  const target = {
    challenge: challenge.value ?? '',
    baseUrl: baseUrl.value, name: name.value, owner: owner.value, repo: repo.value, account: account.value,
    scopes: token.value ? scopes.value.split(',').map(s => s.trim()) : [],
    email: email.value, endpoint: endpoint.value, page: Number(page.value), limit: Number(limit.value),
  }
  const request = { installation: props.plugin.installation, kind: profile.value.kind, action: action.value,
    credential: credential.value, source: source.value ?? '', target }
  const summary = [target.baseUrl, target.owner, target.repo, target.account, target.name, target.email, target.endpoint, target.challenge,
    paged.value ? `Page ${target.page || 1}, limit ${target.limit || 'server default'}` : ''].filter(Boolean).join(' · ')
  if (!await confirm({ title: `Approve ${request.action}?`, confirmLabel: 'Approve binding',
    message: `${summary} ${target.scopes.join(', ')}. ${effect.value} This connection becomes dedicated to protected actions. Ordinary nodes and connection tests will lose access.` })) return
  await refresh(() => pluginClient.approveProtectedBinding(request))
}

async function retire(binding: ProtectedBinding) {
  const reconciled = binding.state === 'uncertain'
  if (!await confirm({ title: reconciled ? 'Have you checked or revoked the remote write?' : 'Retire binding?',
    message: `${binding.action} · ${binding.id}. Existing flows using this binding will stop. A new issuance requires a fresh destination.`,
    confirmLabel: reconciled ? 'Reconciled, retire binding' : 'Retire binding', destructive: true })) return
  await refresh(() => pluginClient.retireProtectedBinding({ id: binding.id, reconciled }))
}
</script>

<template>
  <div class="mt-3 space-y-3 text-sm sm:ml-[3.25rem]">
    <Button
      variant="outline"
      size="sm"
      :aria-expanded="open"
      @click="open = !open"
    >
      Protected HTTP bindings
    </Button>
    <template v-if="open">
      <p
        v-if="error"
        role="alert"
        class="text-destructive"
      >
        {{ error }}
      </p>
      <div
        v-for="row in bindings"
        :key="row.id"
        class="space-y-1 rounded-md border p-3 break-all"
      >
        <strong>{{ row.action }} · {{ row.state }}</strong>
        <p>{{ row.target?.baseUrl }} / {{ row.target?.owner }} {{ row.target?.repo }} {{ row.target?.account }} {{ row.target?.name }} {{ row.target?.scopes.join(', ') }}</p>
        <p>{{ row.target?.email }} {{ row.target?.endpoint }}</p>
        <p v-if="row.target?.challenge">
          Challenge: {{ row.target.challenge }}
        </p>
        <p v-if="row.target?.page || row.target?.limit">
          Page {{ row.target?.page || 1 }}, limit {{ row.target?.limit || 'server default' }}
        </p>
        <p>Binding: {{ row.id }} · Connection: {{ row.credential }}</p>
        <p v-if="row.source">
          Input: {{ row.source }}
        </p>
        <p v-if="row.destination">
          Destination: {{ row.destination }}
        </p>
        <p
          v-if="row.state === 'uncertain'"
          role="alert"
        >
          A request may still be running. Refresh after it finishes. If the result is unknown, check or revoke the remote effect before retiring this binding.
        </p>
        <Button
          size="sm"
          variant="outline"
          :disabled="busy"
          @click="retire(row)"
        >
          {{ row.state === 'uncertain' ? 'Reconcile' : 'Retire' }}
        </Button>
      </div>
      <Button
        size="sm"
        variant="outline"
        :disabled="busy"
        @click="refresh()"
      >
        Refresh bindings
      </Button>
      <p v-if="!plugin.enabled || !plugin.allowCredential">
        Enable the version and approve its connection, host and protected operations first.
      </p>
      <form
        v-else
        class="grid max-w-xl gap-3"
        @submit.prevent="approve"
      >
        <label :for="`${prefix}-action`">Protected action</label>
        <SimpleSelect
          :id="`${prefix}-action`"
          v-model="selected"
          :options="profiles"
        />
        <template v-if="action">
          <label :for="`${prefix}-auth`">Dedicated connection</label>
          <CredentialPicker
            :key="selected"
            v-model="credential"
            :input-id="`${prefix}-auth`"
            :types="[authType]"
          />
          <template v-if="needsInput">
            <label :for="`${prefix}-source`">Protected input</label>
            <CredentialPicker
              v-model="source"
              :input-id="`${prefix}-source`"
              :types="['protectedValue']"
            />
          </template>
          <template v-if="action === 'userVerifyGPGKey'">
            <label :for="`${prefix}-challenge`">Captured challenge</label>
            <CredentialPicker
              v-model="challenge"
              :input-id="`${prefix}-challenge`"
              :types="['forgejoGpgChallenge']"
            />
          </template>
          <label v-if="gpg">GPG key ID (16 uppercase hexadecimal digits)<Input
            v-model="name"
            required
            pattern="[0-9A-F]{16}"
          /></label>
          <label>Service root<Input
            v-model="baseUrl"
            required
            placeholder="https://git.example/forge"
          /></label>
          <label v-if="federation">Signing actor URL<Input
            v-model="endpoint"
            type="url"
            required
            placeholder="https://sender.example/api/v1/activitypub/user-id/1"
          /></label>
          <label v-if="subject">{{ action.startsWith('activitypubPerson') ? 'Receiving user ID' : 'Receiving repository ID' }}<Input
            v-model="account"
            required
            pattern="[1-9][0-9]*"
          /></label>
          <label v-if="activity">Activity ID<Input
            v-model="name"
            required
            pattern="[1-9][0-9]*"
          /></label>
          <template v-if="usesRepo || usesOrg">
            <label>{{ usesOrg ? 'Organization' : 'Owner' }}<Input
              v-model="owner"
              required
            /></label>
            <label v-if="usesRepo">Repository<Input
              v-model="repo"
              required
            /></label>
          </template>
          <template v-if="usesAccount">
            <label>{{ action === 'userUpdateOAuth2Application' ? 'Application ID' : 'Account' }}<Input
              v-model="account"
              required
            /></label>
            <label v-if="token">Scopes, separated by commas<Input
              v-model="scopes"
              required
            /></label>
          </template>
          <label v-if="needsName || token">{{ /(?:Get|Edit)Hook$/.test(action) ? 'Hook ID' : 'Name' }}<Input
            v-model="name"
            required
          /></label>
          <label v-if="action === 'adminCreateUser'">Account email<Input
            v-model="email"
            type="email"
            required
          /></label>
          <label v-if="remote">{{ action.endsWith('OAuth2Application') ? 'Approved HTTPS redirect URI' : 'Approved HTTPS endpoint without credentials or query' }}<Input
            v-model="endpoint"
            type="url"
            required
          /></label>
          <template v-if="paged">
            <label>Page (0 for default)<Input
              v-model.number="page"
              type="number"
              min="0"
              max="100000"
            /></label>
            <label>Page size (0 for default)<Input
              v-model.number="limit"
              type="number"
              min="0"
              max="50"
            /></label>
          </template>
          <p>{{ effect }}</p>
          <p v-if="capture">
            Approval creates an empty, single-use destination.
          </p>
          <Button
            type="submit"
            :disabled="busy || !credential || (needsInput && !source) || (action === 'userVerifyGPGKey' && !challenge)"
          >
            Review binding
          </Button>
        </template>
      </form>
    </template>
  </div>
</template>
