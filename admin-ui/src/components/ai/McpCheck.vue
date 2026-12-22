<script setup lang="ts">
import { onMounted,ref } from 'vue'
import { credentialClient as api,errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog,DialogContent,DialogTitle,DialogDescription,DialogHeader } from '@/components/ui/dialog'
import JsonTextarea from '@/components/JsonTextarea.vue'
import { useConfirm } from '@/composables/useConfirm'
import { entries,record } from '@/flow/fields/agentLibrary'
import type { Credential,McpBindingChange } from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'
import SubflowInputSchemaField from '@/flow/fields/SubflowInputSchemaField.vue'
import AiBreadcrumbs from './AiBreadcrumbs.vue'

const props=defineProps<{server:Credential;host:string}>()
const emit=defineEmits<{close:[];checked:[id:string,status:string]}>()
const auth=useAuthStore()
const confirm=useConfirm()
const credentialId=props.server.id
const busy=ref(false)
const error=ref('')
const protocol=ref('')
const checkId=ref('')
type Tool={name:string;description:string;schema:Record<string,unknown>;hint:boolean;automatic:boolean;args:string;reply?:string}
const tools=ref<Tool[]>([])
const changes=ref<McpBindingChange[]>()
const more=ref(false)
async function run(action:()=>Promise<void>){
  if(busy.value)return
  busy.value=true
  error.value=''
  try{await action()}catch(e){error.value=errorMessage(e)}
  finally{busy.value=false}
}
async function check(){
  checkId.value=''
  changes.value=undefined
  tools.value=[]
  await run(async()=>{
    const response=await api.discoverMcpTools({credentialId})
    tools.value=entries(response.toolsJson).map(t=>{
      if(typeof t.name!=='string'||!record(t.schema))throw new Error('Invalid tool definition.')
      return {name:t.name,description:typeof t.description==='string'?t.description:'',schema:t.schema,hint:t.readOnlyHint===true,automatic:t.automatic===true,args:'{}'}
    })
    protocol.value=response.protocol
    checkId.value=response.checkId
  })
  emit('checked',credentialId,`${error.value?'Failed':'Checked'} ${new Date().toLocaleTimeString()}`)
}
onMounted(check)
function changePolicy(event:Event,t:Tool) {
  const select=event.target
  if(!(select instanceof HTMLSelectElement))return
  const allow=select.value==='automatic'
  select.value=t.automatic?'automatic':'ask'
  void policy([t],allow)
}
function policy(list:Tool[],automatic:boolean){
  return run(async()=>{
    await api.setMcpPolicy({credentialId,checkId:checkId.value,tools:list.map(t=>t.name),automatic})
    for(const t of list)t.automatic=automatic
  })
}
function compare(offset=0){
  return run(async()=>{
    const page=await api.checkMcpBindings({credentialId,checkId:checkId.value,offset})
    changes.value=[...(offset?changes.value??[]:[]),...page.changes]
    more.value=page.more
  })
}
function invoke(t:Tool){
  return run(async()=>{
    t.reply=undefined
    const args:unknown=JSON.parse(t.args)
    if(!record(args))throw new Error('Enter a JSON object.')
    const argumentsJson=JSON.stringify(args)
    if(!await confirm({title:`Run ${t.name} on ${props.server.name}?`,message:`This makes one real call to ${props.host}. Arguments: ${argumentsJson}`,confirmLabel:'Run tool'}))return
    const reply=await api.tryMcpTool({credentialId,checkId:checkId.value,tool:t.name,argumentsJson})
    t.reply=JSON.stringify(JSON.parse(reply.resultJson),null,2)
  })
}
</script>
<template>
  <Dialog
    open
    @update:open="v=>{if(!v)emit('close')}"
  >
    <DialogContent
      class="max-h-[90dvh] w-[calc(100%-2rem)] grid-cols-[minmax(0,1fr)] overflow-y-auto sm:max-w-2xl"
      @close-auto-focus.prevent
    >
      <AiBreadcrumbs
        list="MCP servers"
        :to="{ name: 'mcp-servers' }"
        :current="server.name"
        replace
        class="-mx-6 -mt-6 py-2 pe-12 md:pe-12"
      />
      <DialogHeader>
        <DialogTitle class="wrap-anywhere">
          {{ server.name }}
        </DialogTitle>
        <DialogDescription class="wrap-anywhere">
          {{ host }} · {{ checkId ? `Protocol ${protocol} · ${tools.length} ${tools.length === 1 ? 'tool' : 'tools'}` : busy ? 'Checking connection…' : 'Connection unavailable' }}
        </DialogDescription>
      </DialogHeader>
      <p class="text-sm">
        The policy applies only to Preview. Published flows and ordinary tests call allowed tools directly. New and changed tools ask first.
      </p>
      <p
        v-if="error"
        role="alert"
        class="text-destructive"
      >
        {{ error }}
      </p>
      <div class="flex flex-wrap gap-2">
        <Button
          size="sm"
          variant="outline"
          :disabled="busy"
          @click="check"
        >
          Check again
        </Button>
        <Button
          v-if="checkId"
          size="sm"
          variant="outline"
          :disabled="busy"
          @click="compare()"
        >
          Check bindings
        </Button>
        <template v-if="auth.administrator && tools.length">
          <Button
            size="sm"
            variant="outline"
            :disabled="busy"
            @click="policy(tools,false)"
          >
            Ask first for all
          </Button>
          <Button
            size="sm"
            variant="outline"
            :disabled="busy"
            @click="policy(tools,true)"
          >
            Automatic for all
          </Button>
        </template>
      </div>
      <div
        v-if="changes"
        class="grid gap-2 text-sm"
      >
        <p>{{ changes.length ? 'Review these changed or missing tools:' : 'All saved pins match.' }}</p>
        <RouterLink
          v-for="(row,i) in changes"
          :key="i"
          :to="{name:'flow',params:{id:row.flowId},query:{focusNode:row.nodeId}}"
          class="underline wrap-anywhere"
        >
          {{ row.flowName }} · {{ row.nodeName }} · {{ row.tool }} {{ row.draft?'(draft)':'' }} {{ row.published?'(published)':'' }}
        </RouterLink>
        <Button
          v-if="more"
          :disabled="busy"
          @click="compare(changes.length)"
        >
          Load more
        </Button>
      </div>
      <p v-if="checkId && !tools.length">
        The server lists no tools.
      </p>
      <details
        v-for="t in tools"
        :key="t.name"
        class="min-w-0 space-y-3 border-t py-2 text-sm wrap-anywhere"
      >
        <summary class="cursor-pointer font-medium">
          {{ t.name }} · {{ t.automatic?'Automatic':'Ask first' }}
        </summary>
        <p>{{ t.description }}</p>
        <p v-if="t.hint">
          The server suggests this tool is read-only. This is unverified.
        </p>
        <label v-if="auth.administrator">Preview policy
          <select
            class="rounded-md border bg-background p-1"
            :value="t.automatic?'automatic':'ask'"
            :disabled="busy"
            @change="changePolicy($event,t)"
          >
            <option value="ask">Ask first</option><option value="automatic">Automatic</option>
          </select>
        </label>
        <SubflowInputSchemaField
          :input-id="`mcp-${tools.indexOf(t)}`"
          :model-value="t.schema"
          readonly
          structured
        />
        <template v-if="auth.operator">
          <JsonTextarea
            v-model="t.args"
            :aria-label="`Arguments for ${t.name}`"
          />
          <Button
            :disabled="busy"
            size="sm"
            @click="invoke(t)"
          >
            Try tool
          </Button>
          <pre
            v-if="t.reply"
            class="max-h-60 overflow-auto whitespace-pre-wrap"
          >{{ t.reply }}</pre>
        </template>
      </details>
    </DialogContent>
  </Dialog>
</template>
