<script setup lang="ts">
import { computed,inject,onBeforeUnmount,onMounted,ref,watch } from 'vue'
import { errorMessage,runClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import JsonTextarea from '@/components/JsonTextarea.vue'
import { useAuthStore } from '@/stores/auth'
import type { Flow } from '@/gen/wormation/v1/flow_pb'
import { expressionInputPage } from './dataMapping'
import { agentPreview } from './preview'
import type { Config } from './schema'
import { entries,record } from './fields/agentLibrary'
import AgentLibrary from './fields/AgentLibrary.vue'
import NodeEditorDialog from '@/components/NodeEditorDialog.vue'
import AgentStepDetail from './AgentStepDetail.vue'

const props=defineProps<{nodeId:string;config:Config;draft:()=>Flow;httpCredentials?:string[]}>()
const emit=defineEmits<{change:[patch:Config]}>()
const auth=useAuthStore()
const context=inject(agentPreview)
if(!context)throw new Error('Missing preview context')
const {available,open,drafts}=context
const page=inject(expressionInputPage,undefined)
const items=computed(()=>page?.value?.items??[])
const index=ref(0)
const useItem=ref(false)
const tab=ref('Conversation')
const message=ref('')
const error=ref('')
const status=ref('')
const pending=ref<Record<string,unknown>>()
const sample=ref('{}')
const sampling=ref(false)
const sending=ref(false)
const previewId=ref(crypto.randomUUID())
const runId=ref('')
const steps=ref<string[]>([])
const offered=ref<Record<string,unknown>[]>([])
const past=ref<{role:string;text:string}[]>([])
const last=ref<{inputJson:string;message?:string;config:string}>()
const active=computed(()=>sending.value || ['queued','running','waiting'].includes(status.value))
const selectedDrafts=computed(()=>{
  try {return drafts.value.filter(id=>entries(props.config.skills).some(pin=>pin.id===id))}
  catch {return []}
})
const signature=computed(()=>JSON.stringify([props.config,selectedDrafts.value]))
const conversation=computed(()=>steps.value.flatMap(step=>{
  const data:unknown=JSON.parse(step)
  if(!record(data)||!record(data.message)||typeof data.message.text!=='string'||!data.message.text)return []
  return [{role:data.message.role==='user'?'You':'Agent',text:data.message.text}]
}))
const storageKey=`wormation.preview:${auth.user?.tenantId}:${auth.user?.id}:${props.draft().id}:${props.nodeId}`
const controller=new AbortController()
const signal=controller.signal
let timer:number|undefined
onBeforeUnmount(()=>{controller.abort();window.clearTimeout(timer);available.value=false})
onMounted(async()=>{
  try {
    const result=await runClient.getAgentPreview({},{signal})
    available.value=result.supported
    const saved=sessionStorage.getItem(storageKey)
    if(saved && available.value){
      const cached:unknown=JSON.parse(saved)
      if(record(cached)&&typeof cached.id==='string' && typeof cached.preview==='string' && isUuid(cached.preview)){
        runId.value=cached.id
        previewId.value=cached.preview
        await refresh()
      }
    }
  } catch { /* Older servers do not support preview. */ }
})
function isUuid(value:string):value is ReturnType<typeof crypto.randomUUID>{
  return /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(value)
}
watch(open,v=>{if(v) tab.value='Conversation'})
async function refresh(){
  const id=runId.value
  window.clearTimeout(timer)
  try {
    const result=await runClient.getAgentPreview({runId:id,offset:steps.value.length},{signal})
    if(id!==runId.value || signal.aborted)return
    steps.value.push(...result.stepsJson)
    offered.value=entries(result.offeredJson)
    status.value=result.status
    error.value=result.error
    const question:unknown=result.pendingJson?JSON.parse(result.pendingJson):undefined
    pending.value=record(question)?question:undefined
    if(steps.value.length<result.total || (['running','queued','waiting'].includes(result.status)&& !pending.value)){
      timer=window.setTimeout(refresh,steps.value.length<result.total?0:600)
    }else if(pending.value){
      timer=window.setTimeout(refresh,15000)
    }else sessionStorage.removeItem(storageKey)
  } catch(e){if(!signal.aborted)error.value=errorMessage(e)}
}
async function send(repeat=false){
  if(active.value)return
  const request=repeat?last.value:{inputJson:JSON.stringify(items.value[index.value]??{}),message:useItem.value?undefined:message.value}
  if(!request || request.message?.trim()==='')return
  sending.value=true
  error.value=''
  try {
    // Only the new server can add the isolated trigger. An older replica
    // ignoring agentPreview must reject this triggerless draft.
    const graph=props.draft()
    const draft={...graph,nodes:graph.nodes.filter(n=>n.id===props.nodeId),edges:[]}
    const config=signature.value
    const response=await runClient.startRun({flowId:draft.id,draft,targetNodeId:props.nodeId,inputJson:request.inputJson,
      agentPreview:{previewId:previewId.value,message:request.message,draftSkills:selectedDrafts.value}},{signal})
    runId.value=response.runId
    last.value={...request,config}
    past.value.push(...conversation.value)
    steps.value=[]
    status.value='queued'
    message.value=''
    useItem.value=false
    sessionStorage.setItem(storageKey,JSON.stringify({id:runId.value,preview:previewId.value}))
    await refresh()
  }catch(e){error.value=errorMessage(e)}
  finally{sending.value=false}
}
async function decide(action:'run'|'stop'|'sample'){
  const q=pending.value
  if(!q||sending.value||typeof q.pause_id!=='string'||typeof q.call_id!=='string'||typeof q.step!=='number')return
  sending.value=true
  try{
    await runClient.decideAgentTool({runId:runId.value,step:q.step,pauseId:q.pause_id,callId:q.call_id,action,sampleJson:action==='sample'?sample.value:''},{signal})
    pending.value=undefined
    sampling.value=false
    sample.value='{}'
    await refresh()
  }catch(e){error.value=errorMessage(e)}
  finally{sending.value=false}
}
function reset(){
  sessionStorage.removeItem(storageKey)
  previewId.value=crypto.randomUUID()
  runId.value=''
  steps.value=[]
  past.value=[]
  offered.value=[]
  last.value=undefined
  pending.value=undefined
  status.value=''
  error.value=''
  message.value=''
}
</script>
<template>
  <Button
    v-if="available"
    variant="outline"
    @click="open=true"
  >
    Preview{{ pending?' · Waiting for you':'' }}
  </Button>
  <NodeEditorDialog
    v-model:open="open"
    title="Agent preview"
    description="Model calls are real and count toward the token budget. Preview memory is private and expires after 24 hours."
  >
    <nav class="flex flex-wrap gap-1 border-b p-2 lg:hidden">
      <Button
        v-for="name in ['Setup','Conversation','Steps']"
        :key="name"
        size="sm"
        :variant="tab===name?'default':'ghost'"
        @click="tab=name"
      >
        {{ name }}
      </Button>
    </nav>
    <div class="grid min-h-0 flex-1 text-sm lg:grid-cols-[minmax(18rem,1fr)_1.45fr_1fr] lg:divide-x">
      <section
        class="min-w-0 space-y-3 overflow-auto p-4 lg:block"
        :class="{hidden:tab!=='Setup'}"
      >
        <label>Instructions<Textarea
          :model-value="String(config.system??'')"
          class="min-h-32"
          @update:model-value="v=>emit('change',{system:v})"
        /></label>
        <label>Input text<Textarea
          :model-value="String(config.prompt??'{{ $json }}')"
          @update:model-value="v=>emit('change',{prompt:v})"
        /></label>
        <template
          v-for="field in (['skills','tools'] as const)"
          :key="field"
        >
          <h3 class="font-semibold capitalize">
            {{ field }}
          </h3>
          <AgentLibrary
            :config="config"
            :node-id="`preview-${nodeId}`"
            :field="field"
            :http-credentials="httpCredentials"
            @change="v=>emit('change',{[field]:v})"
          />
        </template>
      </section>
      <section
        class="min-w-0 space-y-4 overflow-auto bg-muted/25 p-4 lg:block"
        :class="{hidden:tab!=='Conversation'}"
      >
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h3 class="font-semibold">
            Conversation
          </h3>
          <Button
            size="sm"
            variant="outline"
            :disabled="active"
            @click="reset"
          >
            Start over
          </Button>
        </div>
        <p
          v-if="selectedDrafts.length"
          class="text-muted-foreground"
        >
          Using {{ selectedDrafts.length }} saved skill draft(s) for this preview only.
        </p>
        <article
          v-for="(entry,i) in [...past,...conversation]"
          :key="i"
          class="rounded-md border bg-background p-3 whitespace-pre-wrap wrap-anywhere"
        >
          <strong class="block">{{ entry.role }}</strong>{{ entry.text }}
        </article>
        <p role="status">
          {{ status }}
        </p>
        <p
          v-if="error"
          role="alert"
          class="text-destructive"
        >
          {{ error }} <Button
            v-if="runId"
            size="sm"
            variant="outline"
            @click="refresh"
          >
            Refresh
          </Button>
        </p>
        <section
          v-if="pending"
          class="space-y-3 rounded-md border bg-background p-3 wrap-anywhere"
        >
          <h3 class="font-semibold">
            Allow {{ pending.name }} on {{ pending.server }}?
          </h3>
          <p v-if="pending.kind==='flow'">
            The entire sub-flow will run without further questions.
          </p>
          <p v-if="pending.remoteTool">
            Remote tool: {{ pending.remoteTool }}
          </p>
          <pre class="whitespace-pre-wrap">{{ JSON.stringify(pending.arguments,null,2) }}</pre>
          <RouterLink
            v-if="auth.administrator && typeof pending.credential==='string'"
            :to="{name:'mcp-servers',query:{server:pending.credential}}"
            target="_blank"
            class="underline"
          >Server policy</RouterLink>
          <JsonTextarea
            v-if="sampling"
            v-model="sample"
            aria-label="Sample reply"
          />
          <div class="flex flex-wrap gap-2">
            <Button
              v-if="!sampling"
              :disabled="sending"
              @click="decide('run')"
            >
              Run
            </Button>
            <Button
              variant="outline"
              :disabled="sending"
              @click="sampling?decide('sample'):sampling=true"
            >
              {{ sampling?'Send sample':'Use sample reply' }}
            </Button>
            <Button
              variant="ghost"
              :disabled="sending"
              @click="decide('stop')"
            >
              Stop
            </Button>
          </div>
        </section>
        <template v-if="!active">
          <div
            v-if="items.length"
            class="flex flex-wrap gap-2"
          >
            <label><input
              v-model="useItem"
              type="radio"
              :value="true"
            > Input item</label>
            <select
              v-model="index"
              aria-label="Item number"
            >
              <option
                v-for="(_,i) in items"
                :key="i"
                :value="i"
              >
                {{ i+1 }}
              </option>
            </select>
            <label><input
              v-model="useItem"
              type="radio"
              :value="false"
            > Message</label>
          </div>
          <Textarea
            v-if="!useItem"
            v-model="message"
            aria-label="Preview message"
            placeholder="Message the agent"
          />
          <pre
            v-else
            class="max-h-40 overflow-auto"
          >{{ JSON.stringify(items[index],null,2) }}</pre>
          <div class="flex flex-wrap gap-2">
            <Button
              :disabled="!useItem && !message.trim()"
              @click="send()"
            >
              Send
            </Button>
            <Button
              v-if="last"
              variant="outline"
              @click="send(true)"
            >
              {{ last.config!==signature?'Configuration changed · ':'' }}Run last message again
            </Button>
          </div>
        </template>
      </section>
      <section
        class="min-w-0 space-y-3 overflow-auto p-4 lg:block"
        :class="{hidden:tab!=='Steps'}"
      >
        <h3 class="font-semibold">
          Steps
        </h3>
        <p
          v-for="(s,i) in offered"
          :key="i"
        >
          Offered {{ s.name }} · {{ s.revision?`v${s.revision}`:'draft' }}
        </p>
        <AgentStepDetail
          v-for="(step,i) in steps"
          :key="i"
          :step="step"
          class="border-t pt-3"
        />
        <strong v-if="status==='succeeded' && config.outputSchema">Validated result</strong>
      </section>
    </div>
  </NodeEditorDialog>
</template>
