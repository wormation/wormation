<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { ref } from 'vue'
import { toast } from 'vue-sonner'
import { pluginClient } from '@/api/client'
import CredentialPicker from '@/components/CredentialPicker.vue'
import { forgeProviders as providers } from '@/lib/forgeCredentials'
import type { Credential } from '@/gen/wormation/v1/credential_pb'
import { MarketplaceInstanceSchema, type MarketplaceInstance, type SearchQuota } from '@/gen/wormation/v1/plugin_pb'
import { useConfirm } from '@/composables/useConfirm'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'

const props = defineProps<{
  instances: MarketplaceInstance[]
  discovery: boolean
  githubCredential: string
  githubRevision: bigint
  releaseCredential: string
  releaseRevision: bigint
  run: (action: () => Promise<void>) => Promise<void>
  reload: () => Promise<void>
  test: (item: MarketplaceInstance) => Promise<void>
  tested?: { credential: string; info?: SearchQuota }
  testDelay: number
}>()
const confirm = useConfirm()
const form = ref<MarketplaceInstance>()
const editingSearch = ref(false)
const editingReleases = ref(false)
const draftSearchCredential = ref('')
const draftReleaseCredential = ref('')

function editSearch() {
  editingReleases.value = false
  draftSearchCredential.value = props.githubCredential
  editingSearch.value = !editingSearch.value
}
function editReleases() {
  editingSearch.value = false
  draftReleaseCredential.value = props.releaseCredential
  editingReleases.value = !editingReleases.value
}
function saveSearch() {
  return props.run(async () => {
    await pluginClient.setGithubSearch({
      credentialId: draftSearchCredential.value,
      expectedRevision: props.githubRevision,
    })
    editingSearch.value = false
    await props.reload()
  })
}
function saveReleases() {
  return props.run(async () => {
    await pluginClient.setGithubReleases({
      credentialId: draftReleaseCredential.value,
      expectedRevision: props.releaseRevision,
    })
    editingReleases.value = false
    await props.reload()
  })
}
function credentialEdited({ id }: { id: string }) {
  if (id !== props.githubCredential && id !== props.releaseCredential) return
  return props.run(props.reload)
}

function edit(item?: MarketplaceInstance) {
  form.value = create(MarketplaceInstanceSchema, item ? { ...item } : { provider: 'forgejo', enabled: true })
}
function changeProvider(item: MarketplaceInstance) {
  item.credentialId = ''
  item.baseUrl = item.provider === 'github' ? 'https://api.github.com' : ''
}
function pick(item: MarketplaceInstance, credential?: Credential) {
  if (!item.id && credential) item.baseUrl = credential.publicMeta.baseUrl ?? ''
}
function save(instance: MarketplaceInstance) {
  return props.run(async () => {
    await pluginClient.saveMarketplaceInstance({ instance })
    form.value = undefined
    await props.reload()
    toast.success('Marketplace instance saved')
  })
}
async function remove(item: MarketplaceInstance) {
  if (!await confirm({
    title: `Remove ${item.name}?`,
    message: 'Pending searches and previews will expire. Installed versions and grants remain available.',
  })) return
  await props.run(async () => {
    await pluginClient.removeMarketplaceInstance({ id: item.id, revision: item.revision })
    await props.reload()
  })
}
</script>
<template>
  <p v-if="!discovery">
    Marketplace discovery is disabled by the operator.
  </p>
  <form
    v-if="form"
    class="grid max-w-xl gap-4"
    @submit.prevent="save(form)"
  >
    <label>Name<Input
      v-model="form.name"
      required
      maxlength="80"
      placeholder="Engineering"
    /></label>
    <label>Provider
      <select
        v-model="form.provider"
        :disabled="!!form.id"
        class="block w-full rounded-md border bg-background p-2"
        @change="changeProvider(form)"
      >
        <option
          v-for="p in providers"
          :key="p.value"
          :value="p.value"
        >{{ p.label }}</option>
      </select>
    </label>
    <div class="space-y-1">
      <label for="instance-credential">API credential</label>
      <CredentialPicker
        :key="form.provider"
        v-model="form.credentialId"
        input-id="instance-credential"
        :anonymous="form.provider !== 'github'"
        :types="[`${form.provider}Api`]"
        :base-url="form.baseUrl"
        :fixed-base-url="form.id || form.provider === 'github' ? form.baseUrl : undefined"
        @picked="pick(form, $event)"
        @edited="form.provider === 'github' && run(reload)"
      />
      <p class="text-xs text-muted-foreground">
        Use a read-only token for discovery. Editing a shared credential also affects workflows that use it.
      </p>
    </div>
    <label>Base URL<Input
      v-model="form.baseUrl"
      required
      type="url"
      :disabled="!!form.id || !!form.credentialId || form.provider === 'github'"
      placeholder="https://git.example.org"
    /></label>
    <label><input
      v-model="form.enabled"
      type="checkbox"
    > Enabled for marketplace searches</label>
    <p
      v-if="form.id"
      class="text-muted-foreground"
    >
      Saving changes cancels pending searches and previews. Add a new instance to change the provider or URL.
    </p>
    <div class="flex flex-wrap gap-2">
      <Button
        type="button"
        variant="outline"
        :disabled="!discovery || (form.provider === 'github' && (!form.credentialId || (tested?.credential === form.credentialId && testDelay > 0)))"
        @click="test(form)"
      >
        Test connection
      </Button>
      <span v-if="form.provider === 'github' && tested && tested.credential === form.credentialId">
        <span v-if="testDelay">Retry in {{ testDelay }}s. </span>
        <span v-if="tested.info?.remaining !== undefined">{{ tested.info.remaining }} searches remaining. </span>
        <span v-if="tested.info?.resetEpoch">Resets {{ new Date(Number(tested.info.resetEpoch) * 1000).toLocaleTimeString() }}.</span>
      </span>
      <Button
        type="submit"
        :disabled="form.provider === 'github' && !form.credentialId"
      >
        Save instance
      </Button>
      <Button
        type="button"
        variant="ghost"
        @click="form = undefined"
      >
        Cancel
      </Button>
    </div>
  </form>
  <template v-else>
    <Button @click="edit()">
      Add instance
    </Button>
    <div class="space-y-2 border-b pb-3">
      <p>
        <strong>GitHub</strong> · Built-in · https://github.com
      </p>
      <template v-if="discovery">
        <div class="flex flex-wrap items-center gap-2">
          <span>Search: {{ githubCredential ? 'Authenticated · public only (up to 30 searches/minute)' : 'Anonymous (up to 10 searches/minute)' }}</span>
          <Button
            variant="outline"
            @click="editSearch"
          >
            {{ editingSearch ? 'Cancel' : 'Configure GitHub search' }}
          </Button>
        </div>
        <template v-if="editingSearch">
          <label for="github-search">GitHub API credential for public search only</label>
          <CredentialPicker
            v-model="draftSearchCredential"
            input-id="github-search"
            anonymous
            :types="['githubApi']"
            base-url="https://api.github.com"
            fixed-base-url="https://api.github.com"
            @edited="credentialEdited"
          />
          <Button
            :disabled="draftSearchCredential === githubCredential"
            @click="saveSearch"
          >
            {{ draftSearchCredential ? 'Save search credential' : 'Restore anonymous search' }}
          </Button>
        </template>
        <div class="flex flex-wrap items-center gap-2">
          <span>Releases: {{ releaseCredential ? 'Authenticated · public releases (typically 5,000 requests/hour)' : 'Anonymous (60 requests/hour per IP)' }}</span>
          <Button
            variant="outline"
            @click="editReleases"
          >
            {{ editingReleases ? 'Cancel' : 'Configure GitHub releases' }}
          </Button>
        </div>
        <template v-if="editingReleases">
          <label for="github-releases">GitHub API credential for public releases and downloads</label>
          <CredentialPicker
            v-model="draftReleaseCredential"
            input-id="github-releases"
            anonymous
            :types="['githubApi']"
            base-url="https://api.github.com"
            fixed-base-url="https://api.github.com"
            @edited="credentialEdited"
          />
          <p class="text-muted-foreground">
            Use a public read-only token. Changing this setting invalidates pending GitHub release reviews.
          </p>
          <Button
            :disabled="draftReleaseCredential === releaseCredential"
            @click="saveReleases"
          >
            {{ draftReleaseCredential ? 'Save release credential' : 'Restore anonymous releases' }}
          </Button>
        </template>
      </template>
    </div>
    <div
      v-for="item in instances"
      :key="item.id"
      class="flex flex-wrap items-center justify-between gap-3 border-b pb-3"
    >
      <div class="min-w-0 break-all">
        <strong>{{ item.name }}</strong> · {{ providers.find(p => p.value === item.provider)?.label }} · {{ item.enabled ? 'Enabled' : 'Disabled' }}
        <p class="text-muted-foreground">
          {{ item.baseUrl }} · {{ item.credentialId ? 'API token' : 'Anonymous' }}
        </p>
      </div>
      <div class="flex gap-2">
        <Button
          variant="outline"
          @click="edit(item)"
        >
          Edit
        </Button>
        <Button
          variant="ghost"
          @click="remove(item)"
        >
          Remove
        </Button>
      </div>
    </div>
  </template>
</template>
