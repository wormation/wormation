<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { credentialClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { create } from '@bufbuild/protobuf'
import { ConnectLocatorSchema, type SecretManager } from '@/gen/wormation/v1/credential_pb'
import ConnectLocatorFields from './ConnectLocatorFields.vue'
import SimpleSelect from './SimpleSelect.vue'

const props = defineProps<{ manager?: SecretManager; usage?: string[] }>()
const emit = defineEmits<{ saved: [manager: SecretManager] }>()
const open = defineModel<boolean>('open', { required: true })
const name = ref('')
const provider = ref('openbao')
const connect = computed(() => provider.value === 'onepassword')
const locator = ref(create(ConnectLocatorSchema))
const origin = ref('')
const mount = ref('secret')
const authMount = ref('approle')
const method = ref('token')
const roleId = ref('')
const secret = ref('')
const path = ref('')
const key = ref('')
const feedback = ref('')
const busy = ref(false)
const draft = computed(() => ({
  manager: { id: props.manager?.id, revision: props.manager?.revision, name: name.value.trim(), provider: provider.value,
    origin: origin.value.trim(), mount: connect.value ? '' : mount.value.trim(), authMount: method.value === 'token' ? '' : authMount.value.trim() },
  secret: secret.value, roleId: method.value === 'token' ? '' : roleId.value,
}))
watch(open, (active) => {
  locator.value = create(ConnectLocatorSchema)
  secret.value = roleId.value = path.value = key.value = feedback.value = ''
  if (!active) return
  const m = props.manager
  name.value = m?.name ?? 'Production'
  provider.value = m?.provider ?? 'openbao'
  origin.value = m?.origin ?? ''
  mount.value = m?.mount ?? 'secret'
  authMount.value = m?.authMount || 'approle'
  method.value = m?.authMount ? 'approle' : 'token'
}, { immediate: true })
watch(method, () => { roleId.value = secret.value = '' })
watch(provider, () => {
  if (!props.manager) method.value = 'token'
  locator.value = create(ConnectLocatorSchema)
  secret.value = path.value = key.value = ''
})
watch([draft, path, key, locator], () => { feedback.value = '' }, { deep: true })
async function submit(save: boolean) {
  if (busy.value) return
  busy.value = true
  feedback.value = ''
  try {
    if (method.value === 'approle' && !authMount.value.trim()) throw new Error('Enter the AppRole mount.')
    if (save) {
      const { manager } = await credentialClient.saveSecretManager(draft.value)
      if (manager) {
        open.value = false
        emit('saved', manager)
      }
    } else {
      const { result } = await credentialClient.checkSecretManager({ draft: draft.value, path: path.value, key: key.value,
        connect: connect.value ? locator.value : undefined })
      feedback.value = result
    }
  } catch (e) { feedback.value = errorMessage(e) } finally { busy.value = false }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="max-h-[90vh] overflow-y-auto">
      <DialogHeader>
        <DialogTitle>{{ manager ? 'Edit' : 'Add' }} secret manager</DialogTitle>
        <DialogDescription>Workers read secrets when a credential is used. Save without checking to leave the connection untested.</DialogDescription>
      </DialogHeader>
      <form
        class="grid gap-4 text-sm"
        @submit.prevent.stop="submit(true)"
      >
        <fieldset
          :disabled="busy"
          class="grid gap-3"
        >
          <p
            v-if="usage?.length"
            class="text-muted-foreground"
          >
            Changes affect: {{ usage.join(', ') }}
          </p>
          <div class="grid grid-cols-2 gap-3">
            <label>Provider<SimpleSelect
              aria-label="Provider"
              :model-value="provider"
              :disabled="!!manager"
              :options="[{value:'openbao',label:'OpenBao'},{value:'vault',label:'HashiCorp Vault'},{value:'onepassword',label:'1Password Connect'}]"
              @update:model-value="provider = $event ?? provider"
            /></label>
            <label>Name<Input
              v-model="name"
              required
            /></label>
          </div>
          <label>Server URL<Input
            v-model="origin"
            type="url"
            required
            :placeholder="connect ? 'https://connect.example.com' : 'https://bao.example.com'"
          /></label>
          <label v-if="!connect">Authentication<SimpleSelect
            :model-value="method"
            :options="[{value:'token',label:'Token'},{value:'approle',label:'AppRole'}]"
            @update:model-value="method = $event ?? method"
          /></label>
          <template v-if="method === 'approle'">
            <p class="text-xs text-muted-foreground">
              Use a reusable Secret ID for unattended runs.
            </p>
            <label>Role ID<Input
              v-model="roleId"
              autocomplete="off"
            /></label>
          </template>
          <label>{{ connect ? 'Connect access token' : method === 'token' ? 'Token' : 'Secret ID' }}<Input
            v-model="secret"
            type="password"
            autocomplete="new-password"
            :placeholder="manager ? 'Leave login fields blank to keep current credentials' : ''"
          /></label>
          <details v-if="!connect">
            <summary class="cursor-pointer">
              Advanced · KV v2 mount: {{ mount }}
            </summary>
            <label>KV v2 mount<Input
              v-model="mount"
              required
            /></label>
            <label v-if="method === 'approle'">AppRole mount<Input v-model="authMount" /></label>
          </details>
          <ConnectLocatorFields
            v-if="connect"
            v-model="locator"
          />
          <details v-else>
            <summary class="cursor-pointer">
              Check a known secret
            </summary>
            <label>Secret path<Input
              v-model="path"
              placeholder="orders/api"
            /></label>
            <label>Key<Input
              v-model="key"
              placeholder="token"
            /></label>
          </details>
        </fieldset>
        <p
          v-if="feedback"
          role="status"
        >
          {{ feedback }}
        </p>
        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            class="mr-auto"
            :disabled="busy"
            @click="submit(false)"
          >
            {{ connect ? 'Check known field' : 'Test connection' }}
          </Button>
          <Button
            type="button"
            variant="ghost"
            :disabled="busy"
            @click="open=false"
          >
            Cancel
          </Button>
          <Button
            type="submit"
            :disabled="busy"
          >
            Save
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
