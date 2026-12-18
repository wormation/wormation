<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { EmptySchema } from '@bufbuild/protobuf/wkt'
import { useObjectUrl } from '@vueuse/core'
import { nextTick, ref, shallowRef, useTemplateRef, watch } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, teamClient } from '@/api/client'
import InstanceLogoResizeDialog from '@/components/InstanceLogoResizeDialog.vue'
import TenantAvatar from '@/components/TenantAvatar.vue'
import TenantMetadataFields from '@/components/TenantMetadataFields.vue'
import TimezoneSelect from '@/components/TimezoneSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { rememberLogo } from '@/lib/tenantLogos'
import { useAppearanceStore } from '@/stores/appearance'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const appearance = useAppearanceStore()
const name = ref('')
const timezone = ref('UTC')
const description = ref('')
const tags = ref<string[]>([])
const icon = ref<string>()
const busy = ref(false)
const error = ref('')
const source = shallowRef<File>()
const staged = shallowRef<Blob>()
const preview = useObjectUrl(staged)
const file = useTemplateRef<HTMLInputElement>('file')
watch(() => auth.activeTenant, tenant => {
  if (!tenant) return
  name.value = tenant.name
  timezone.value = tenant.timezone || 'UTC'
  description.value = tenant.description
  tags.value = [...tenant.tags]
  icon.value = tenant.icon
}, { immediate: true })

async function save(action: 'details' | 'upload' | 'reset') {
  const current = auth.activeTenant
  if (!current || busy.value || auth.tenantContextStale || auth.switchingTenant) return
  busy.value = true
  error.value = ''
  try {
    if (action === 'details') {
      const { tenant } = await teamClient.updateTenantProfile({
        timezone: timezone.value === current.timezone ? undefined : timezone.value,
        name: name.value, description: description.value, tags: tags.value,
        iconChange: icon.value === current.icon ? undefined : icon.value
          ? { case: 'setIcon', value: icon.value } : { case: 'clearIcon', value: create(EmptySchema) },
      })
      if (tenant) auth.tenants = auth.tenants.map(t => t.id === tenant.id ? tenant : t)
    } else {
      const upload = staged.value
      if (action === 'upload' && !upload) return
      const { logo } = await teamClient.setTenantLogo({
        change: action === 'upload' && upload ? { case: 'upload', value: new Uint8Array(await upload.arrayBuffer()) }
          : { case: 'reset', value: create(EmptySchema) },
      })
      if (logo) rememberLogo(current.id, logo)
      current.hasLogo = !!logo
      current.logoVersion = logo?.version ?? ''
      staged.value = undefined
    }
    toast.success(action === 'details' ? 'Tenant details saved' : 'Tenant logo updated')
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    busy.value = false
  }
}

function choose() {
  const image = file.value?.files?.[0]
  if (!file.value || !image) return
  file.value.value = ''
  error.value = ''
  if (!image.size || image.size > 20 * 1024 * 1024 || !['image/png', 'image/jpeg', 'image/webp'].includes(image.type)) {
    error.value = 'Choose a PNG, JPEG or WebP up to 20 MiB.'
  } else source.value = image
}
async function finish(blob?: Blob) {
  if (blob) staged.value = blob
  source.value = undefined
  await nextTick()
  document.getElementById('choose-tenant-logo')?.focus()
}
</script>

<template>
  <section class="mx-auto max-w-3xl space-y-5 p-5">
    <h1 class="text-2xl font-semibold">
      Tenant profile
    </h1>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <template v-if="auth.activeTenant">
      <form
        class="grid gap-3 rounded-lg border p-4"
        @submit.prevent="save('details')"
      >
        <h2 class="font-semibold">
          Tenant details
        </h2>
        <Label for="tenant-name">Name</Label>
        <Input
          id="tenant-name"
          v-model="name"
          required
          :disabled="busy"
        />
        <Label for="tenant-slug">Slug</Label>
        <Input
          id="tenant-slug"
          :model-value="auth.activeTenant.slug"
          readonly
        />
        <Label for="tenant-timezone">Default time zone</Label>
        <TimezoneSelect
          id="tenant-timezone"
          v-model="timezone"
          label="Default time zone"
          :disabled="busy"
        />
        <p class="text-sm text-muted-foreground">
          New flows inherit this time zone. Publish each affected flow to update its production schedule and future runs.
        </p>
        <TenantMetadataFields
          v-model:description="description"
          v-model:tags="tags"
          v-model:icon="icon"
          :disabled="busy"
        />
        <Button
          type="submit"
          class="justify-self-start"
          :disabled="busy"
        >
          Save details
        </Button>
      </form>
      <form
        class="grid gap-3 rounded-lg border p-4"
        @submit.prevent="save('upload')"
      >
        <h2 class="font-semibold">
          Tenant logo
        </h2>
        <p class="text-sm text-muted-foreground">
          A saved logo takes precedence over the icon. Choose a PNG, JPEG or WebP up to 20 MiB. Saved images must fit within 1024 × 1024 pixels and 512 KiB.
        </p>
        <img
          v-if="preview"
          :src="preview"
          class="size-16 object-contain"
          alt="Selected tenant logo"
        >
        <TenantAvatar
          v-else
          :tenant="{ ...auth.activeTenant, icon }"
          class="size-16 text-4xl"
        />
        <input
          ref="file"
          type="file"
          hidden
          accept="image/png,image/jpeg,image/webp"
          @change="choose"
        >
        <div class="flex flex-wrap gap-2">
          <Button
            id="choose-tenant-logo"
            type="button"
            variant="outline"
            :disabled="busy"
            @click="file?.click()"
          >
            Choose logo…
          </Button>
          <Button
            type="submit"
            :disabled="busy || !staged"
          >
            Save logo
          </Button>
          <Button
            v-if="staged"
            type="button"
            variant="ghost"
            :disabled="busy"
            @click="staged = undefined"
          >
            Discard
          </Button>
          <Button
            type="button"
            variant="ghost"
            :disabled="busy || !auth.activeTenant.hasLogo"
            @click="save('reset')"
          >
            Reset to icon fallback
          </Button>
        </div>
      </form>
    </template>
    <p
      v-else
      role="status"
    >
      Waiting for tenant details…
    </p>
    <InstanceLogoResizeDialog
      v-if="source"
      :file="source"
      variant="tenant"
      :scheme-id="appearance.resolved.scheme.id"
      @apply="finish"
      @close="finish()"
    />
  </section>
</template>
