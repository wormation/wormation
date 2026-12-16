<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { credentialClient, errorMessage } from '@/api/client'
import SecretManagerDialog from '@/components/SecretManagerDialog.vue'
import { Button } from '@/components/ui/button'
import { useConfirm } from '@/composables/useConfirm'
import { formatTime } from '@/flow/runview'
import type { ManagedSecret, SecretManager } from '@/gen/wormation/v1/credential_pb'

const managers = ref<SecretManager[]>([])
const refs = ref<ManagedSecret[]>([])
const editing = ref<SecretManager>()
const open = ref(false)
const error = ref('')
const confirm = useConfirm()
const checking = ref('')
function references(id: string) { return refs.value.filter(r => r.managerId === id) }
async function load() {
  error.value = ''
  try {
    const data = await credentialClient.listSecretManagers({})
    managers.value = data.managers
    refs.value = data.references
  } catch (e) { error.value = errorMessage(e) }
}
onMounted(load)
function edit(m?: SecretManager) { editing.value = m; open.value = true }
async function check(manager: SecretManager) {
  checking.value = manager.id
  try {
    await credentialClient.checkSecretManager({draft:{manager}})
    await load()
  } catch (e) { error.value = errorMessage(e) } finally { checking.value = '' }
}
async function remove(m: SecretManager, r?:ManagedSecret) {
  if (!await confirm({title: r ? 'Remove reference?' : 'Delete secret manager?', message:`Remove “${r?.label ?? m.name}” from Wormation? The vault itself is not changed.`,confirmLabel:'Remove',destructive:true})) return
  try {
    await credentialClient.deleteSecretManager({id:r?.id ?? m.id,revision:m.revision,reference:!!r})
    await load()
  } catch (e) { error.value = errorMessage(e) }
}
</script>
<template>
  <section class="space-y-5 p-5">
    <header class="flex flex-wrap items-center justify-between gap-3">
      <div>
        <h2 class="text-lg font-semibold">
          Secret managers
        </h2>
        <p class="text-sm text-muted-foreground">
          Connect OpenBao, HashiCorp Vault or 1Password Connect, then choose a field in a credential or OAuth app.
        </p>
      </div>
      <Button @click="edit()">
        Add secret manager
      </Button>
    </header>
    <p
      v-if="error"
      role="alert"
      class="text-sm text-destructive"
    >
      {{ error }}
    </p>
    <article
      v-for="m in managers"
      :key="m.id"
      class="grid gap-3 border-t py-4 text-sm"
    >
      <div class="flex flex-wrap items-center gap-2">
        <div class="mr-auto min-w-0">
          <h3 class="font-semibold">
            {{ m.name }} · {{ m.provider === 'onepassword' ? '1Password Connect' : m.provider === 'vault' ? 'HashiCorp Vault' : m.provider === 'openbao' ? 'OpenBao' : 'Unknown provider' }}
          </h3>
          <p class="break-all text-muted-foreground">
            {{ m.origin }} · {{ m.mount ? `${m.mount} · ` : '' }}{{ m.authMount ? 'AppRole' : 'Token' }}
          </p>
        </div>
        <Button
          size="sm"
          variant="outline"
          :disabled="!!checking"
          @click="m.provider === 'onepassword' ? edit(m) : check(m)"
        >
          {{ checking === m.id ? 'Checking…' : m.provider === 'onepassword' ? 'Check known field' : 'Test connection' }}
        </Button>
        <Button
          size="sm"
          variant="outline"
          @click="edit(m)"
        >
          Edit
        </Button>
        <Button
          size="sm"
          variant="ghost"
          :disabled="!!references(m.id).length"
          @click="remove(m)"
        >
          Delete
        </Button>
      </div>
      <p role="status">
        {{ m.result || 'Untested' }} {{ m.checkedAt ? `· ${formatTime(m.checkedAt)}` : '' }}
      </p>
      <div
        v-for="r in references(m.id)"
        :key="r.id"
        class="flex items-center gap-3 border-l-2 pl-4"
      >
        <div class="mr-auto min-w-0 break-all">
          {{ r.label }}
          <p class="text-muted-foreground">
            {{ r.usage.length ? `Used by ${r.usage.join(', ')}` : 'Unused' }}
          </p>
        </div>
        <Button
          size="sm"
          variant="ghost"
          :disabled="!!r.usage.length"
          @click="remove(m,r)"
        >
          Remove reference
        </Button>
      </div>
    </article>
    <SecretManagerDialog
      v-model:open="open"
      :manager="editing"
      :usage="editing ? references(editing.id).flatMap(r=>r.usage) : []"
      @saved="load"
    />
  </section>
</template>
