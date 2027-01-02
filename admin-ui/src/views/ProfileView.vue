<script setup lang="ts">
import { Copy, Palette, Ticket } from '@lucide/vue'
import { ref, watch } from 'vue'
import { authClient } from '@/api/client'
import AppearanceDialog from '@/components/AppearanceDialog.vue'
import NotificationPreferences from '@/components/NotificationPreferences.vue'
import ProfilePasskeys from '@/components/ProfilePasskeys.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { copyMcpUrl } from '@/lib/copyMcpUrl'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const appearanceOpen = ref(false)
const retry = ref(0)
type Endpoint = { state: 'loading' | 'failed' | 'unconfigured' } | { state: 'ready'; url: string }
const endpoint = ref<Endpoint>({ state: 'loading' })

watch([() => auth.user, () => auth.tenantContextStale, retry], async ([user, stale], _, onCleanup) => {
  endpoint.value = { state: 'loading' }
  if (!user || auth.needsTenantSelection || stale) return
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  try {
    const { url } = await authClient.listMcpConnections({}, { signal: controller.signal })
    if (!controller.signal.aborted) endpoint.value = url ? { state: 'ready', url } : { state: 'unconfigured' }
  } catch {
    if (!controller.signal.aborted) endpoint.value = { state: 'failed' }
  }
}, { immediate: true })

function restoreFocus(event: Event) {
  event.preventDefault()
  document.getElementById('profile-appearance')?.focus()
}
</script>

<template>
  <div
    v-if="auth.user && !auth.needsTenantSelection"
    class="h-full overflow-y-auto"
  >
    <div class="mx-auto max-w-3xl divide-y px-5 py-6 text-sm sm:px-8">
      <h1 class="pb-5 text-2xl font-semibold">
        My profile
      </h1>
      <div class="grid gap-6 py-6 sm:grid-cols-2">
        <section>
          <h2 class="mb-3 text-base font-semibold">
            Account
          </h2>
          <dl class="wrap-anywhere">
            <dt class="text-muted-foreground">
              Display name
            </dt>
            <dd class="mb-3">
              {{ auth.user.displayName.trim() || 'Not set' }}
            </dd>
            <dt class="text-muted-foreground">
              Email
            </dt>
            <dd>{{ auth.user.email }}</dd>
          </dl>
        </section>
        <section>
          <h2 class="mb-3 text-base font-semibold">
            Access
          </h2>
          <dl class="wrap-anywhere">
            <dt class="text-muted-foreground">
              {{ auth.loadingTenants || auth.activeTenant?.name ? 'Active tenant' : 'Tenant ID' }}
            </dt>
            <dd class="mb-3">
              {{ auth.loadingTenants ? 'Loading…' : auth.activeTenant?.name || auth.user.tenantId }}
            </dd>
            <dt class="text-muted-foreground">
              Tenant role
            </dt>
            <dd class="capitalize">
              {{ auth.user.role }}
            </dd>
          </dl>
          <p
            v-if="auth.installationAdmin"
            class="mt-3 font-medium"
          >
            Installation administrator
          </p>
        </section>
      </div>
      <ProfilePasskeys
        v-if="!auth.switchingTenant && !auth.tenantContextStale"
        :key="`keys:${auth.user.id}:${auth.user.tenantId}`"
      />
      <NotificationPreferences
        v-if="auth.operator && !auth.switchingTenant && !auth.tenantContextStale"
        :key="`${auth.user.id}:${auth.user.tenantId}`"
        :identity="`${auth.user.id}:${auth.user.tenantId}`"
        :email="auth.user.email"
        :tenant="auth.activeTenant?.name || 'the active tenant'"
      />
      <section class="space-y-3 py-6">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h2
            id="mcp-url-label"
            class="text-base font-semibold"
          >
            MCP server URL
          </h2>
          <RouterLink
            to="/mcp-connections"
            class="text-primary underline underline-offset-4"
          >
            MCP connections
          </RouterLink>
        </div>
        <template v-if="endpoint.state === 'ready'">
          <p class="text-muted-foreground">
            Paste this URL into your coding agent, then authorize access in your browser.
          </p>
          <div class="flex flex-wrap gap-2">
            <Input
              aria-labelledby="mcp-url-label"
              readonly
              :model-value="endpoint.url"
              class="flex-1 basis-56 bg-muted font-mono"
            />
            <Button @click="copyMcpUrl(endpoint.url)">
              <Copy /> Copy URL
            </Button>
          </div>
        </template>
        <div
          v-else-if="endpoint.state === 'failed'"
          role="alert"
          class="flex flex-wrap items-center gap-3"
        >
          Could not load the MCP server URL.
          <Button
            variant="outline"
            @click="retry++"
          >
            Retry
          </Button>
        </div>
        <p v-else-if="endpoint.state === 'unconfigured'">
          Ask your administrator to configure the public MCP server URL.
        </p>
        <p
          v-else
          role="status"
        >
          Loading MCP server URL…
        </p>
      </section>
      <section class="space-y-3 py-6">
        <h2 class="text-base font-semibold">
          Personal settings
        </h2>
        <div class="flex flex-wrap items-center gap-3">
          <Button
            id="profile-appearance"
            variant="outline"
            aria-haspopup="dialog"
            @click="appearanceOpen = true"
          >
            <Palette /> Appearance
          </Button>
          <span class="text-muted-foreground">Applies to this browser only.</span>
        </div>
        <Button
          as-child
          variant="outline"
        >
          <RouterLink to="/api-tokens">
            <Ticket /> API tokens
          </RouterLink>
        </Button>
      </section>
      <AppearanceDialog
        v-if="appearanceOpen"
        v-model:open="appearanceOpen"
        @close-auto-focus="restoreFocus"
      />
    </div>
  </div>
</template>
