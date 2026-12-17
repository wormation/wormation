<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'

import { errorMessage, teamClient } from '@/api/client'
import TenantAvatar from '@/components/TenantAvatar.vue'
import TenantRecovery from './TenantRecovery.vue'
import TenantMetadataFields from '@/components/TenantMetadataFields.vue'
import { tenantSearchText } from '@/lib/tenantLogos'
import { notifyError } from '@/lib/errorNotifications'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Table, TableBody, TableCell, TableEmpty, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import type { InstallationTenant } from '@/gen/wormation/v1/team_pb'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const recovery = ref<InstanceType<typeof TenantRecovery>>()
const controller = new AbortController()
const tenants = ref<InstallationTenant[]>([])
const filter = ref('')
const loading = ref(true)
const loadError = ref('')
const name = ref('')
const slug = ref('')
const description = ref('')
const tags = ref<string[]>([])
const icon = ref<string>()
const creating = ref(false)
const createError = ref('')

const visibleTenants = computed(() => {
  const search = filter.value.toLowerCase().trim()
  return tenants.value.filter(t => tenantSearchText(t).toLowerCase().includes(search))
})

async function load() {
  loading.value = true
  loadError.value = ''
  try {
    const result = await teamClient.listInstallationTenants({}, { signal: controller.signal, timeoutMs: 8_000 })
    tenants.value = result.tenants
  } catch (error) {
    if (!controller.signal.aborted) loadError.value = errorMessage(error) || 'Try loading the list again.'
  } finally {
    loading.value = false
  }
}

async function switchTenant(tenantId: string) {
  try {
    await auth.switchTenant(tenantId)
  } catch (error) {
    notifyError('Could not switch tenants', { error })
  }
}

async function createTenant() {
  if (creating.value || loading.value || auth.switchingTenant) return
  creating.value = true
  createError.value = ''
  let created = false
  try {
    const { tenantId } = await teamClient.createTenant({ name: name.value, slug: slug.value, description: description.value, tags: tags.value, icon: icon.value })
    if (controller.signal.aborted) return
    created = true
    name.value = ''
    slug.value = ''
    description.value = ''
    tags.value = []
    icon.value = undefined
    filter.value = ''
    if (auth.switchingTenant) await load()
    else await auth.switchTenant(tenantId)
  } catch (error) {
    if (controller.signal.aborted) return
    if (created) {
      notifyError('Tenant created, but switching failed', { error })
      await load()
    } else {
      createError.value = errorMessage(error) || 'Try again.'
    }
  } finally {
    creating.value = false
  }
}

onMounted(load)
onUnmounted(() => controller.abort())
</script>

<template>
  <section class="mx-auto max-w-5xl space-y-5 p-5">
    <header>
      <h1 class="text-2xl font-semibold">
        Tenants
      </h1>
      <p class="mt-1 max-w-prose text-sm text-muted-foreground">
        View all tenants in this installation. You can switch to a tenant when you’re a member and your
        session meets its sign-in policy.
      </p>
    </header>

    <section
      aria-labelledby="create-tenant-title"
      class="space-y-3 rounded-lg border bg-muted/25 p-4"
    >
      <h2
        id="create-tenant-title"
        class="font-semibold"
      >
        Create a tenant
      </h2>
      <form
        class="flex flex-wrap items-end gap-3"
        @submit.prevent="createTenant"
      >
        <div class="w-full space-y-2 sm:w-48">
          <Label for="tenant-name">Name</Label>
          <Input
            id="tenant-name"
            v-model="name"
            :disabled="creating"
            required
          />
        </div>
        <div class="w-full space-y-2 sm:w-48">
          <Label for="tenant-slug">Slug</Label>
          <Input
            id="tenant-slug"
            v-model="slug"
            :disabled="creating"
            placeholder="customer-portal"
            required
          />
        </div>
        <TenantMetadataFields
          v-model:description="description"
          v-model:tags="tags"
          v-model:icon="icon"
          :disabled="creating"
        />
        <Button
          type="submit"
          :disabled="creating || loading || !!auth.switchingTenant"
        >
          {{ creating ? 'Creating…' : 'Create tenant' }}
        </Button>
      </form>
      <p
        v-if="createError"
        role="alert"
        class="text-sm text-destructive"
      >
        Could not create the tenant. {{ createError }}
      </p>
    </section>

    <TenantRecovery
      ref="recovery"
      @restored="load"
    />
    <p
      v-if="loading"
      role="status"
      class="text-sm text-muted-foreground"
    >
      Loading tenants…
    </p>
    <div
      v-else-if="loadError"
      class="flex flex-wrap items-center justify-between gap-3 rounded-md border border-destructive/30 p-3"
    >
      <p
        role="alert"
        class="text-sm text-destructive"
      >
        Could not load tenants. {{ loadError }}
      </p>
      <Button
        size="sm"
        variant="outline"
        :disabled="creating"
        @click="load"
      >
        Retry
      </Button>
    </div>
    <div
      v-else
      class="flex flex-col gap-3"
    >
      <Input
        v-model="filter"
        type="search"
        aria-label="Filter by tenant name or slug"
        placeholder="Search names, slugs, descriptions or tags"
        class="max-w-sm"
      />
      <div class="overflow-hidden rounded-lg border">
        <Table>
          <TableHeader class="bg-muted/40">
            <TableRow>
              <TableHead scope="col">
                Tenant
              </TableHead>
              <TableHead scope="col">
                Your role
              </TableHead>
              <TableHead
                scope="col"
                class="text-right"
              >
                Access
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            <TableRow
              v-for="tenant in visibleTenants"
              :key="tenant.id"
            >
              <th
                scope="row"
                class="w-1/2 p-2 text-left align-middle font-medium wrap-anywhere"
              >
                <TenantAvatar
                  :tenant="tenant"
                  class="mr-2 size-6"
                />
                {{ tenant.name }}
                <span class="block text-xs font-normal text-muted-foreground">{{ tenant.slug }}</span>
                <span class="block text-sm font-normal whitespace-normal">{{ tenant.description }}</span>
                <Badge
                  v-for="tag in tenant.tags"
                  :key="tag"
                  class="mr-1"
                  variant="secondary"
                >
                  {{ tag }}
                </Badge>
              </th>
              <TableCell
                v-if="tenant.role"
                class="capitalize"
              >
                {{ tenant.role }}
              </TableCell>
              <TableCell
                v-else
                class="text-muted-foreground whitespace-normal"
              >
                No membership
              </TableCell>
              <TableCell class="text-right whitespace-normal">
                <Badge
                  v-if="tenant.id === auth.user?.tenantId"
                  variant="secondary"
                >
                  Active
                </Badge>
                <Button
                  v-else-if="tenant.canSwitch"
                  size="sm"
                  variant="outline"
                  :aria-label="`Switch to ${tenant.name}`"
                  :disabled="creating || !!auth.switchingTenant"
                  @click="switchTenant(tenant.id)"
                >
                  {{ auth.switchingTenant === tenant.id ? 'Switching…' : 'Switch' }}
                </Button>
                <span
                  v-else-if="tenant.role"
                  class="text-sm text-muted-foreground"
                >SSO required</span>
                <span
                  v-else
                  class="text-sm text-muted-foreground"
                >Unavailable</span>
                <Button
                  class="ml-2"
                  size="sm"
                  variant="outline"
                  :disabled="recovery?.busy"
                  :aria-label="`Back up ${tenant.name}`"
                  @click="recovery?.select(tenant)"
                >
                  Back up
                </Button>
                <Button
                  class="ml-2 text-destructive"
                  size="sm"
                  variant="outline"
                  :disabled="recovery?.busy"
                  :aria-label="`Delete tenant ${tenant.name}`"
                  @click="recovery?.reviewDeletion(tenant.id)"
                >
                  Delete tenant…
                </Button>
              </TableCell>
            </TableRow>
            <TableEmpty
              v-if="visibleTenants.length === 0"
              :colspan="3"
            >
              <p role="status">
                {{ filter.trim() ? 'No matching tenants.' : 'No tenants found.' }}
              </p>
            </TableEmpty>
          </TableBody>
        </Table>
      </div>
    </div>
  </section>
</template>
