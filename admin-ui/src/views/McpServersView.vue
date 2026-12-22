<script setup lang="ts">
import { computed,ref, shallowRef, watch } from 'vue'
import { useSessionStorage } from '@vueuse/core'
import { useRoute } from 'vue-router'
import { credentialClient as api, errorMessage } from '@/api/client'
import CredentialEditor from '@/components/CredentialEditor.vue'
import AiNavigation from '@/components/ai/AiNavigation.vue'
import McpCheck from '@/components/ai/McpCheck.vue'
import { Button } from '@/components/ui/button'
import { useConfirm } from '@/composables/useConfirm'
import type { Credential,CredentialFlowReference } from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'

const auth=useAuthStore()
const route=useRoute()
const confirm=useConfirm()
const servers=shallowRef<Credential[]>([])
const editing=shallowRef<Credential>()
const open=ref(false)
const selected=shallowRef<Credential>()
const busy=ref(false)
const error=ref('')
const usage=ref<{id:string; flows:CredentialFlowReference[]; next?:number}>()
const checked=useSessionStorage<Record<string,string>>(computed(()=>`wormation.mcp.checked:${auth.user?.tenantId}:${auth.user?.id}`),{})
function host(server:Credential) {
  try {return new URL(server.publicMeta.baseUrl).host} catch {return 'Host unavailable'}
}
async function load() {
  const tenant=auth.user?.tenantId
  busy.value=true
  error.value=''
  usage.value=undefined
  selected.value=undefined
  try {
    const response=await api.listCredentials({includeUsage:true})
    if (tenant!==auth.user?.tenantId) return
    servers.value=response.credentials.filter(s=>s.type==='mcpServer')
    selected.value=servers.value.find(s=>s.id===route.query.server)
  } catch(e) {error.value=errorMessage(e)}
  finally {busy.value=false}
}
watch(()=>auth.user?.tenantId,()=>{ servers.value=[];open.value=false;void load() },{immediate:true})
async function flows(id:string,offset=0) {
  busy.value=true
  error.value=''
  try {
    const page=await api.listCredentialFlows({credentialId:id,offset})
    if (!servers.value.some(s=>s.id===id)) return
    usage.value={id,flows:[...(offset && usage.value?.id===id ? usage.value.flows : []),...page.flows],next:page.nextOffset}
  } catch(e) {error.value=errorMessage(e)}
  finally {busy.value=false}
}
async function remove(s:Credential) {
  if (!await confirm({title:`Delete ${s.name}?`,message:'This removes the credential and its preview policy.',confirmLabel:'Delete'})) return
  try { await api.deleteCredential({id:s.id});await load() }
  catch(e) {error.value=errorMessage(e)}
}
</script>
<template>
  <section class="mx-auto max-w-6xl space-y-5 p-4 sm:p-6">
    <AiNavigation />
    <header class="flex flex-wrap items-center justify-between gap-3">
      <h1 class="text-2xl font-semibold">
        MCP servers
      </h1>
      <Button
        v-if="auth.administrator"
        @click="editing=undefined;open=true"
      >
        Add server
      </Button>
    </header>
    <p class="text-sm text-muted-foreground">
      Your agents call these servers. For clients accessing Wormation, open <RouterLink
        class="underline"
        to="/mcp-connections"
      >MCP connections</RouterLink>.
    </p>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <p
      v-if="!servers.length && !error"
      role="status"
    >
      {{ busy ? 'Loading servers…' : 'No MCP Server credentials in this tenant.' }}
    </p>
    <ul class="divide-y border-y text-sm">
      <li
        v-for="s in servers"
        :key="s.id"
        class="flex flex-wrap items-center gap-3 py-4"
      >
        <div class="min-w-0 basis-full wrap-anywhere sm:flex-1">
          <strong>{{ s.name }}</strong>
          <p class="text-muted-foreground">
            {{ host(s) }} · {{ checked[s.id] ?? 'Not checked this session' }}
          </p>
        </div>
        <Button
          size="sm"
          variant="ghost"
          :disabled="busy || !s.flowCount"
          @click="usage?.id===s.id ? usage=undefined : flows(s.id)"
        >
          {{ s.flowCount ?? 0 }} {{ s.flowCount===1n?'flow':'flows' }}
        </Button>
        <Button
          size="sm"
          variant="outline"
          @click="selected=s"
        >
          Check connection
        </Button>
        <template v-if="auth.administrator">
          <Button
            size="sm"
            variant="ghost"
            @click="editing=s;open=true"
          >
            Edit
          </Button>
          <Button
            size="sm"
            variant="ghost"
            @click="remove(s)"
          >
            Delete
          </Button>
        </template>
        <div
          v-if="usage?.id===s.id"
          class="grid basis-full gap-2 pl-3"
        >
          <RouterLink
            v-for="flow in usage.flows"
            :key="flow.id"
            :to="{name:'flow',params:{id:flow.id}}"
            class="underline"
          >{{ flow.name }}</RouterLink>
          <Button
            v-if="usage.next"
            variant="outline"
            :disabled="busy"
            @click="flows(s.id,usage.next)"
          >
            Load more
          </Button>
        </div>
      </li>
    </ul>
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
      @close="selected=undefined"
      @checked="(id,status)=>checked[id]=status"
    />
  </section>
</template>
