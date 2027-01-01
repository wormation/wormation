<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { toast } from 'vue-sonner'
import { authClient, errorMessage } from '@/api/client'
import CodeSnippet from '@/components/CodeSnippet.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { useConfirm } from '@/composables/useConfirm'
import { formatTime } from '@/flow/runview'
import { copyMcpUrl } from '@/lib/copyMcpUrl'
import { oauthSnippets } from '@/lib/apiAccess'
import type { ListMcpConnectionsResponse, McpConnection, McpTool } from '@/gen/wormation/v1/auth_pb'

const confirm = useConfirm()
const data = ref<ListMcpConnectionsResponse>()
const busy = ref(false)
const error = ref('')
const query = ref('')
const selected = ref('')
const allowed = ref<string[]>([])
const current = computed(() => data.value?.connections.find(c => c.id === selected.value))
const client = ref('claude-code')
const profileName = ref('Inspect flows')
const profiles = computed(() => data.value?.profiles.map(p => ({ value: p.name, label: p.name })) ?? [])
const profile = computed(() => data.value?.profiles.find(p => p.name === profileName.value))
const examples = computed(() => oauthSnippets(data.value?.url ?? '', profile.value?.scopes))
const clients = computed(() => examples.value.map(({ id, label }) => ({ value: id, label })))
const example = computed(() => examples.value.find(entry => entry.id === client.value))
const groups = computed(() => {
  const result = new Map<string, McpTool[]>()
  const term = query.value.trim().toLowerCase()
  for (const tool of data.value?.tools ?? []) {
    if (!`${tool.category} ${tool.name} ${tool.description}`.toLowerCase().includes(term)) continue
    const group = result.get(tool.category) ?? []
    group.push(tool)
    result.set(tool.category, group)
  }
  return result
})

function reason(connection: McpConnection, tool: McpTool) {
  if (!tool.permitted) return 'Unavailable for your role or tenant policy'
  if (!tool.requiredScopes.every(scope => connection.scopes.includes(scope)
    || (scope === 'environment-variables:write' && connection.scopes.includes('admin')))) return 'Missing scope'
  return connection.tools.includes(tool.name) ? '' : 'Requires new consent'
}

function select(connection?: McpConnection) {
  selected.value = connection?.id ?? ''
  allowed.value = connection?.tools.slice() ?? []
  query.value = ''
}

async function load() {
  busy.value = true
  error.value = ''
  try {
    const response = await authClient.listMcpConnections({})
    data.value = response
    if (!profile.value) profileName.value = 'Inspect flows'
    select(response.connections.find(c => c.id === selected.value) ?? response.connections[0])
  } catch (e) {
    data.value = undefined
    error.value = errorMessage(e)
  } finally {
    busy.value = false
  }
}

async function change(connection: McpConnection, revoke: boolean) {
  const accepted = await confirm({
    title: revoke ? 'Revoke connection?' : 'Remove tool access?',
    message: `${connection.name} will need new consent to regain access.`,
    confirmLabel: revoke ? 'Revoke' : 'Remove access',
    destructive: true,
  })
  if (!accepted) return
  busy.value = true
  try {
    if (revoke) await authClient.revokeApiToken({ id: connection.id })
    else await authClient.restrictMcpConnection({ id: connection.id, tools: allowed.value })
    toast.success(revoke ? 'Connection revoked' : 'Tool access updated')
    await load()
  } catch (e) {
    error.value = errorMessage(e)
  } finally {
    busy.value = false
  }
}

onMounted(load)
</script>

<template>
  <section class="mx-auto max-w-6xl space-y-6 p-6">
    <header class="flex items-center justify-between gap-4">
      <h1 class="text-2xl font-semibold">
        MCP connections
      </h1>
      <Button
        variant="outline"
        :disabled="busy"
        @click="load"
      >
        Refresh
      </Button>
    </header>
    <p class="text-sm text-muted-foreground">
      These clients access Wormation. To manage tools your agents call, open AI → MCP servers.
    </p>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <p class="max-w-2xl text-sm text-muted-foreground">
      Sign in with OAuth 2.0 to choose individual tools for each agent in this tenant.
      For manual bearer tokens, use
      <RouterLink
        class="underline"
        to="/api-tokens"
      >API tokens</RouterLink>.
    </p>
    <template v-if="data">
      <div
        v-if="data.url"
        class="space-y-2"
      >
        <h2 class="font-medium">
          Connect an agent with OAuth 2.0
        </h2>
        <div class="flex flex-wrap items-center gap-3">
          <code class="break-all rounded bg-muted px-3 py-2">{{ data.url }}</code>
          <Button
            variant="outline"
            @click="copyMcpUrl(data.url)"
          >
            Copy URL
          </Button>
        </div>
        <p class="text-sm text-muted-foreground">
          Choose a tool profile below to see which scopes to request. Review the tools when you sign in.
        </p>
        <details class="space-y-3 text-sm">
          <summary class="cursor-pointer font-medium">
            Client setup examples
          </summary>
          <div class="grid max-w-xl gap-3 sm:grid-cols-2">
            <SimpleSelect
              v-model="client"
              :options="clients"
              aria-label="OAuth client"
            />
            <SimpleSelect
              v-if="profiles.length"
              v-model="profileName"
              :options="profiles"
              aria-label="Tool profile"
            />
          </div>
          <template v-if="profile">
            <p>{{ profile.description }}</p>
            <p
              v-if="profile.scopes.includes('admin')"
              class="font-medium"
            >
              Confirm administrative access separately at sign-in. Permanent deletion needs its own confirmation.
            </p>
            <p>Requested scopes: <code class="break-words select-all">{{ profile.scopes.join(' ') }}</code></p>
          </template>
          <template v-if="example">
            <p>{{ example.hint }}</p>
            <CodeSnippet
              :key="`${example.id}-${profileName}`"
              :code="example.code"
              :language="example.language"
              :file="example.file"
            />
          </template>
        </details>
      </div>
      <p v-else>
        Ask your administrator to configure WORMATION_PUBLIC_BASE_URL to enable OAuth discovery.
      </p>
      <p
        v-if="!current"
        class="border-t py-6 text-muted-foreground"
      >
        No active OAuth connections. Refresh after authorizing your agent.
      </p>
      <div
        v-else
        class="grid items-start gap-6 border-t pt-6 md:grid-cols-[16rem_1fr]"
      >
        <nav
          aria-label="Active connections"
          class="grid gap-1"
        >
          <button
            v-for="c in data.connections"
            :key="c.id"
            class="rounded-md p-3 text-left hover:bg-accent aria-current:bg-muted"
            :aria-current="c.id === current.id ? 'true' : undefined"
            :disabled="busy"
            @click="select(c)"
          >
            <bdi class="block break-all font-medium">{{ c.name }}</bdi>
            <span class="text-xs text-muted-foreground">Expires {{ formatTime(c.expiresAt) }}</span>
          </button>
        </nav>
        <div class="min-w-0 space-y-4">
          <div class="flex flex-wrap items-start justify-between gap-3">
            <div>
              <h2 class="break-all text-lg font-semibold">
                <bdi>{{ current.name }}</bdi>
              </h2>
              <p class="text-sm text-muted-foreground">
                Last used: {{ current.lastUsedAt ? formatTime(current.lastUsedAt) : 'Never' }}
              </p>
            </div>
            <Button
              variant="destructive"
              :disabled="busy"
              @click="change(current, true)"
            >
              Revoke
            </Button>
          </div>
          <code class="text-xs">{{ current.scopes.join(' · ') }}</code>
          <p v-if="current.legacy">
            This connection uses scopes only. Revoke and reconnect to select individual tools.
          </p>
          <template v-else>
            <p class="text-sm">
              Each tool includes all its permitted actions. Uncheck tools to remove access. To remove scopes, revoke and reconnect. To add tools, authorize again from your agent.
            </p>
            <div class="flex flex-wrap items-center gap-3">
              <Input
                v-model="query"
                class="min-w-48 flex-1"
                aria-label="Search tools"
                placeholder="Search tools"
              />
              <Button
                :disabled="busy || allowed.length === current.tools.length"
                @click="change(current, false)"
              >
                Save restrictions
              </Button>
            </div>
            <p v-if="!groups.size">
              No matching tools.
            </p>
            <fieldset
              v-for="[category, tools] in groups"
              :key="category"
              class="w-full min-w-0"
            >
              <legend class="pb-2 font-semibold">
                {{ category }}
              </legend>
              <label
                v-for="tool in tools"
                :key="tool.name"
                class="flex items-start gap-3 border-t py-3 text-sm"
              >
                <input
                  v-model="allowed"
                  type="checkbox"
                  class="mt-1"
                  :value="tool.name"
                  :disabled="busy || !current.tools.includes(tool.name)"
                >
                <span class="min-w-0">
                  <code class="break-all">{{ tool.name }}</code>
                  <span class="ml-2 text-xs text-muted-foreground">{{ tool.requiredScopes.join(' + ') }}</span>
                  <span class="block text-muted-foreground">{{ tool.description }}</span>
                  <span class="text-xs font-medium">{{ reason(current, tool) }}</span>
                </span>
              </label>
            </fieldset>
          </template>
        </div>
      </div>
    </template>
  </section>
</template>
