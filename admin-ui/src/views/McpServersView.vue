<script setup lang="ts">
import { Pencil, Plus, ServerCog, Trash2 } from '@lucide/vue'
import { useSessionStorage } from '@vueuse/core'
import { computed, ref, shallowRef, useTemplateRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { credentialClient as api, errorMessage } from '@/api/client'
import CredentialEditor from '@/components/CredentialEditor.vue'
import AiDirectory from '@/components/ai/AiDirectory.vue'
import McpCheck from '@/components/ai/McpCheck.vue'
import { Button } from '@/components/ui/button'
import { TableCell, TableRow } from '@/components/ui/table'
import { useConfirm } from '@/composables/useConfirm'
import FlowRowMenu from '@/flow/FlowRowMenu.vue'
import type { Credential, CredentialFlowReference } from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const confirm = useConfirm()
const directory = useTemplateRef('directory')
const servers = shallowRef<Credential[]>([])
const editing = shallowRef<Credential>()
const open = ref(false)
const busy = ref(false)
const error = ref('')
const usage = ref<{ id: string; flows: CredentialFlowReference[]; next?: number }>()
const checked = useSessionStorage<Record<string, string>>(computed(() => `wormation.mcp.checked:${auth.user?.tenantId}:${auth.user?.id}`), {})
const { serverSearch, serverTenant } = router.options.history.state
const search = ref(serverTenant === auth.user?.tenantId && typeof serverSearch === 'string' ? serverSearch : '')
const selected = computed(() => servers.value.find(s => s.id === route.query.server))
const filtered = computed(() => {
  const term = search.value.trim().toLowerCase()
  return servers.value.filter(s => s.name.toLowerCase().includes(term) || host(s).toLowerCase().includes(term))
})

function host(server: Credential) {
  try { return new URL(server.publicMeta.baseUrl).host || 'Host unavailable' }
  catch { return 'Host unavailable' }
}

function details(id: string) {
  return {
    name: 'mcp-servers', query: { server: id },
    state: { serverSearch: search.value, serverTenant: auth.user?.tenantId },
  }
}

watch(() => route.query.server, (id, previous) => {
  if (route.name === 'mcp-servers' && id === undefined) {
    directory.value?.focusRow(typeof previous === 'string' ? previous : undefined)
  }
}, { flush: 'post' })

async function load() {
  const tenant = auth.user?.tenantId
  busy.value = true
  error.value = ''
  usage.value = undefined
  try {
    const response = await api.listCredentials({ includeUsage: true })
    if (tenant !== auth.user?.tenantId) return
    servers.value = response.credentials.filter(s => s.type === 'mcpServer')
  } catch (e) {
    if (tenant === auth.user?.tenantId) error.value = errorMessage(e)
  } finally {
    if (tenant === auth.user?.tenantId) busy.value = false
  }
}

watch(() => auth.user?.tenantId, () => {
  servers.value = []
  editing.value = undefined
  open.value = false
  search.value = ''
  void router.replace({ name: 'mcp-servers' })
  void load()
})
void load()

async function flows(id: string, offset = 0) {
  busy.value = true
  error.value = ''
  try {
    const page = await api.listCredentialFlows({ credentialId: id, offset })
    if (!servers.value.some(s => s.id === id)) return
    const previous = offset && usage.value?.id === id ? usage.value.flows : []
    usage.value = { id, flows: [...previous, ...page.flows], next: page.nextOffset }
  } catch (e) { error.value = errorMessage(e) }
  finally { busy.value = false }
}

function edit(server?: Credential) {
  editing.value = server
  open.value = true
}

async function remove(s: Credential) {
  if (!await confirm({ title: `Delete ${s.name}?`, message: 'This removes the credential and its preview policy.', confirmLabel: 'Delete' })) return
  try {
    await api.deleteCredential({ id: s.id })
    await load()
  } catch (e) { error.value = errorMessage(e) }
}
</script>

<template>
  <AiDirectory
    ref="directory"
    v-model="search"
    title="MCP servers"
    placeholder="Search by name or host"
    search-label="Search MCP servers"
    :columns="['Last check', 'Flows']"
    :pending="busy"
    :error="error"
    :empty="!filtered.length"
    :filtered="!!search.trim()"
    empty-message="No MCP Server credentials in this tenant."
    @clear="search = ''"
    @retry="load"
  >
    <template #action>
      <Button
        v-if="auth.administrator"
        @click="edit()"
      >
        <Plus /> Add server
      </Button>
    </template>
    <template #filters>
      <p class="text-sm text-muted-foreground">
        Your agents call these servers. For clients accessing Wormation, open
        <RouterLink
          class="underline hover:text-foreground"
          to="/mcp-connections"
        >MCP connections</RouterLink>.
      </p>
    </template>
    <template
      v-for="s in filtered"
      :key="s.id"
    >
      <TableRow class="max-md:grid max-md:grid-cols-[minmax(0,1fr)_auto] max-md:py-2">
        <TableCell class="whitespace-normal">
          <RouterLink
            :to="details(s.id)"
            :data-resource-id="s.id"
            aria-current-value="false"
            class="inline-flex items-center gap-1.5 rounded-sm font-medium wrap-anywhere text-primary-text hover:underline focus-visible:outline-2 focus-visible:outline-ring"
          >
            <ServerCog
              aria-hidden="true"
              class="size-4 shrink-0 text-muted-foreground"
            />
            {{ s.name }}
          </RouterLink>
          <p class="ms-5.5 text-xs wrap-anywhere text-muted-foreground">
            {{ host(s) }}
          </p>
        </TableCell>
        <TableCell class="whitespace-normal text-muted-foreground max-md:col-span-2 max-md:py-0.5 max-md:ps-7.5">
          <span class="md:hidden">Last check: </span>
          {{ checked[s.id] ?? 'Not checked this session' }}
        </TableCell>
        <TableCell class="max-md:col-start-1 max-md:py-1 max-md:ps-7.5">
          <Button
            v-if="s.flowCount"
            size="sm"
            variant="ghost"
            class="-ms-3"
            :aria-expanded="usage?.id === s.id"
            :disabled="busy"
            @click="usage?.id === s.id ? usage = undefined : flows(s.id)"
          >
            {{ s.flowCount }} {{ s.flowCount === 1n ? 'flow' : 'flows' }}
          </Button>
          <span v-else>0 flows</span>
        </TableCell>
        <TableCell class="max-md:col-span-2 max-md:py-1 max-md:ps-7.5">
          <div class="flex items-center gap-2">
            <Button
              size="sm"
              variant="outline"
              @click="router.push(details(s.id))"
            >
              Check connection
            </Button>
            <FlowRowMenu
              v-if="auth.administrator"
              toolbar
              :label="`Actions for server ${s.name}`"
              :actions="[
                { label: 'Edit', icon: Pencil, disabled: busy, run: () => edit(s) },
                { label: 'Delete', icon: Trash2, destructive: true, disabled: busy, run: () => remove(s) },
              ]"
            />
          </div>
        </TableCell>
      </TableRow>
      <TableRow v-if="usage?.id === s.id">
        <TableCell
          :colspan="4"
          class="ps-7.5 whitespace-normal"
        >
          <div class="grid justify-items-start gap-2">
            <RouterLink
              v-for="flow in usage.flows"
              :key="flow.id"
              :to="{ name: 'flow', params: { id: flow.id } }"
              class="wrap-anywhere text-primary-text hover:underline"
            >{{ flow.name }}</RouterLink>
            <Button
              v-if="usage.next"
              variant="outline"
              :disabled="busy"
              @click="flows(s.id, usage.next)"
            >
              Load more
            </Button>
          </div>
        </TableCell>
      </TableRow>
    </template>
    <template #footer>
      <p
        v-if="route.query.server !== undefined && !selected && !busy && !error"
        role="alert"
        class="my-3 text-sm"
      >
        Server unavailable.
        <RouterLink
          replace
          :to="{ name: 'mcp-servers' }"
          class="text-primary-text underline"
        >Back to MCP servers</RouterLink>
      </p>
      <CredentialEditor
        v-if="auth.administrator"
        v-model:open="open"
        :credential="editing"
        :allowed-types="['mcpServer']"
        @saved="load"
      />
      <McpCheck
        v-if="selected"
        :key="selected.id"
        :server="selected"
        :host="host(selected)"
        @close="router.replace({ name: 'mcp-servers' })"
        @checked="(id, status) => checked[id] = status"
      />
    </template>
  </AiDirectory>
</template>
