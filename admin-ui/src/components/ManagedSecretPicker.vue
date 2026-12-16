<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { computed, onMounted, ref } from 'vue'
import { credentialClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { ConnectLocatorSchema, ManagedSecretSchema, type ManagedSecret, type SecretManager } from '@/gen/wormation/v1/credential_pb'
import ConnectLocatorFields from './ConnectLocatorFields.vue'
import SecretManagerDialog from './SecretManagerDialog.vue'
import SimpleSelect from './SimpleSelect.vue'

const value = defineModel<ManagedSecret>()
const managers = ref<SecretManager[]>([])
const references = ref<ManagedSecret[]>([])
const managerId = ref<string>()
const connecting = ref(false)
const busy = ref(false)
const path = ref('')
const key = ref('')
const locator = ref(create(ConnectLocatorSchema))
const label = ref('')
const search = ref('')
const feedback = ref('')
const adding = ref(false)
const manager = computed(() => managers.value.find(m => m.id === managerId.value))
const connect = computed(() => manager.value?.provider === 'onepassword')
const current = computed(() => value.value?.id ? references.value.find(r => r.id === value.value?.id) : value.value)
const available = computed(() => references.value.filter(r => r.managerId === managerId.value))
const matches = computed(() => available.value.filter(r => r.label.toLowerCase().includes(search.value.toLowerCase())))
const prefix = computed(() => `${manager.value?.mount}/data/`)
async function load(saved?: SecretManager) {
  try {
    const data = await credentialClient.listSecretManagers({})
    managers.value = data.managers
    references.value = data.references
    managerId.value = saved?.id ?? current.value?.managerId ?? (data.managers.length === 1 ? data.managers[0]?.id : undefined)
  } catch (e) { feedback.value = errorMessage(e) }
}
onMounted(() => load())
function change(id?: string) {
  locator.value = create(ConnectLocatorSchema)
  managerId.value = id
  value.value = undefined
  search.value = path.value = key.value = label.value = feedback.value = ''
  adding.value = false
}
async function check() {
  const m = manager.value
  if (!m) return
  const selected = current.value ?? create(ManagedSecretSchema, connect.value
    ? { managerId: m.id, connect: locator.value, label: label.value.trim() }
    : { managerId:m.id, path:path.value, key:key.value, label:label.value.trim() || `${path.value} · ${key.value}` })
  if (!selected.label) { feedback.value = 'Enter a reusable label.'; return }
  if (!connect.value && (!selected.path || !selected.key)) { feedback.value = 'Enter a path and key.'; return }
  busy.value = true
  try {
    const response = await credentialClient.checkSecretManager({ draft:{manager:m}, path:selected.path, key:selected.key, connect:selected.connect })
    feedback.value = response.result
    if (response.ok && !current.value) value.value = selected
  } catch (e) { feedback.value = errorMessage(e) } finally { busy.value = false }
}
</script>

<template>
  <fieldset
    :disabled="busy"
    class="grid min-w-0 gap-2 rounded-md border p-3 font-normal"
  >
    <template v-if="current && manager">
      <span class="break-all">{{ manager.name }} → {{ current.label }}</span>
      <div class="flex gap-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          @click="change(manager.id)"
        >
          Change
        </Button>
        <Button
          type="button"
          variant="outline"
          size="sm"
          @click="check"
        >
          Check
        </Button>
      </div>
    </template>
    <template v-else>
      <SimpleSelect
        v-if="managers.length"
        aria-label="Secret manager"
        :model-value="managerId"
        :disabled="busy"
        placeholder="Choose a manager"
        :options="managers.map(m=>({value:m.id,label:m.name}))"
        @update:model-value="change"
      />
      <Button
        type="button"
        variant="link"
        class="justify-self-start px-0"
        @click="connecting=true"
      >
        Connect a secret manager
      </Button>
      <template v-if="manager">
        <template v-if="available.length && !adding">
          <Input
            v-model="search"
            aria-label="Search saved secrets"
            placeholder="Search saved secrets"
          />
          <div class="grid max-h-40 overflow-auto">
            <Button
              v-for="r in matches"
              :key="r.id"
              type="button"
              variant="ghost"
              class="justify-start"
              @click="value=create(ManagedSecretSchema,{id:r.id})"
            >
              {{ r.label }}
            </Button>
          </div>
          <Button
            type="button"
            variant="outline"
            @click="adding=true"
          >
            Use a new secret
          </Button>
        </template>
        <template v-else>
          <ConnectLocatorFields
            v-if="connect"
            v-model="locator"
          />
          <template v-else>
            <label>Secret path (relative to {{ manager.mount }})<Input
              v-model="path"
              placeholder="orders/api"
            /></label>
            <Button
              v-if="path.startsWith(prefix)"
              type="button"
              variant="link"
              @click="path=path.slice(prefix.length)"
            >
              Remove {{ prefix }} prefix
            </Button>
            <label>Key<Input
              v-model="key"
              placeholder="token"
            /></label>
          </template>
          <label>Label<Input
            v-model="label"
            :placeholder="connect ? 'Orders API token' : `${path} · ${key}`"
          /></label>
          <p class="text-xs text-muted-foreground">
            Saving makes this reference reusable by other credential editors in this tenant.
          </p>
          <Button
            type="button"
            variant="outline"
            @click="check"
          >
            Check &amp; use
          </Button>
          <Button
            v-if="available.length"
            type="button"
            variant="ghost"
            @click="adding=false"
          >
            Back to saved secrets
          </Button>
        </template>
      </template>
    </template>
    <p
      v-if="feedback"
      role="status"
    >
      {{ feedback }}
    </p>
    <SecretManagerDialog
      v-model:open="connecting"
      @saved="load"
    />
  </fieldset>
</template>
