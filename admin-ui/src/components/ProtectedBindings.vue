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

const props = defineProps<{ plugin: PluginVersion }>()
const flows = useFlowStore()
const confirm = useConfirm()
const open = ref(false)
const busy = ref(false)
const error = ref('')
const bindings = ref<ProtectedBinding[]>([])
const kind = ref<string>()
const credential = ref<string>()
const source = ref<string>()
const baseUrl = ref('')
const owner = ref('')
const repo = ref('')
const account = ref('')
const name = ref('')
const scopes = ref('read:user')
const profiles = computed(() => props.plugin.kinds.flatMap(value => {
  const descriptor = flows.typeMap.get(value)
  if (!descriptor) return []
  try {
    const schema: unknown = JSON.parse(descriptor.configSchemaJson)
    if (schema && typeof schema === 'object' && 'protectedHttp' in schema && typeof schema.protectedHttp === 'string') {
      return [{ value, label: `${descriptor.displayName} · ${schema.protectedHttp}`, action: schema.protectedHttp }]
    }
  } catch { return [] }
  return []
}))
const action = computed(() => profiles.value.find(p => p.value === kind.value)?.action)
const needsInput = computed(() => action.value === 'updateRepoSecret' || action.value === 'exchange')
const runner = computed(() => action.value === 'declareRepoRunner')
const usesRepo = computed(() => action.value === 'updateRepoSecret' || action.value === 'registerRepoRunner' || runner.value)
const token = computed(() => action.value === 'userCreateToken')
const capture = computed(() => token.value || action.value === 'registerRepoRunner' || action.value === 'exchange')
const prefix = computed(() => `protected-${props.plugin.installation}`)
watch(kind, () => {
  credential.value = source.value = undefined
  owner.value = repo.value = account.value = name.value = baseUrl.value = ''
  scopes.value = 'read:user'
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
  if (!kind.value || !action.value || !credential.value) return
  const target = {
    baseUrl: baseUrl.value, name: name.value, owner: owner.value, repo: repo.value, account: account.value,
    scopes: token.value ? scopes.value.split(',').map(s => s.trim()) : [],
  }
  const request = { installation: props.plugin.installation, kind: kind.value, action: action.value,
    credential: credential.value, source: source.value ?? '', target }
  const effect = capture.value ? 'Issue and store one new credential.' : needsInput.value
    ? 'Create or replace the named secret.' : runner.value
      ? 'Declare this runner with version wormation and clear its labels.' : 'Verify the account.'
  const summary = [target.baseUrl, target.owner, target.repo, target.account, target.name].filter(Boolean).join('/')
  if (!await confirm({ title: `Approve ${request.action}?`, confirmLabel: 'Approve binding',
    message: `${summary} ${target.scopes.join(', ')}. ${effect} This connection becomes dedicated to protected actions. Ordinary nodes and connection tests will lose access.` })) return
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
          v-model="kind"
          :options="profiles"
        />
        <template v-if="action">
          <label :for="`${prefix}-auth`">Dedicated connection</label>
          <CredentialPicker
            :key="kind"
            v-model="credential"
            :input-id="`${prefix}-auth`"
            :types="token || action === 'exchange' ? ['httpBasic'] : runner ? ['forgejoRunner'] : ['forgejoApi']"
          />
          <template v-if="needsInput">
            <label :for="`${prefix}-source`">Protected input</label>
            <CredentialPicker
              v-model="source"
              :input-id="`${prefix}-source`"
              :types="['protectedValue']"
            />
          </template>
          <label>Service root<Input
            v-model="baseUrl"
            required
            placeholder="https://git.example/forge"
          /></label>
          <template v-if="usesRepo">
            <label>Owner<Input
              v-model="owner"
              required
            /></label>
            <label>Repository<Input
              v-model="repo"
              required
            /></label>
          </template>
          <template v-if="token">
            <label>Account<Input
              v-model="account"
              required
            /></label>
            <label>Scopes, separated by commas<Input
              v-model="scopes"
              required
            /></label>
          </template>
          <label v-if="usesRepo || token">Name<Input
            v-model="name"
            required
          /></label>
          <p v-if="capture">
            Approval creates an empty, single-use destination.
          </p>
          <Button
            type="submit"
            :disabled="busy || !credential || (needsInput && !source)"
          >
            Review binding
          </Button>
        </template>
      </form>
    </template>
  </div>
</template>
