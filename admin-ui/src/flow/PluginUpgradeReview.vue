<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, shallowRef } from 'vue'
import { clone, equals } from '@bufbuild/protobuf'
import { assistantClient, errorMessage, flowClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from '@/components/ui/sheet'
import { AssistantPurpose } from '@/gen/wormation/v1/assistant_pb'
import { FlowSchema, type Flow, type PluginUpgradeCandidate, type ReviewPluginUpgradeResponse } from '@/gen/wormation/v1/flow_pb'
import { useFlowStore } from '@/stores/flows'
import { toast } from 'vue-sonner'
import { parseConfig } from './convert'
import { mappings, type Mapping } from './upgradeMappings'

const props = defineProps<{
  initial: { id?: string, target?: string }
  draft: () => Flow
  blocked: boolean
  assistant: boolean
  apply: (draft: Flow) => boolean
}>()
const emit = defineEmits<{ close: [] }>()
const store = useFlowStore()
const base = props.draft()
const candidates = shallowRef<PluginUpgradeCandidate[]>([])
const release = ref('')
const edits = ref(new Map<string,string>())
const preview = shallowRef<ReviewPluginUpgradeResponse>()
const busy = ref(false)
const error = ref('')
const answer = ref('')
const suggestions = ref<Mapping[]>([])
const controller = new AbortController()
const options = {signal:controller.signal}
const pin = (item:PluginUpgradeCandidate) => `${item.package}@${item.target.split('@').at(-1)}`
const releases = computed(() => new Map(candidates.value.map(c => [pin(c),c])))
const choices = computed(() => candidates.value.filter(c => pin(c)===release.value)
  .sort((a,b)=>a.version.localeCompare(b.version, undefined, { numeric: true })))
const selection = computed(() => choices.value.filter(c=>edits.value.has(c.nodeId)).map(c=>({
  nodeId:c.nodeId,source:c.source,target:c.target,configJson:edits.value.get(c.nodeId),
})))
function reset(){
  preview.value=undefined
  answer.value=''
  suggestions.value=[]
  error.value=''
}
function toggle(c:PluginUpgradeCandidate){
  reset()
  if (!edits.value.delete(c.nodeId)) edits.value.set(c.nodeId,base.nodes.find(n=>n.id===c.nodeId)?.configJson || '{}')
}
function edit(id: string, event: Event) {
  if (!(event.currentTarget instanceof HTMLTextAreaElement)) return
  edits.value.set(id, event.currentTarget.value)
  reset()
}
async function run(action:()=>Promise<void>){
  if (busy.value) return
  busy.value=true
  error.value=''
  try { await action() }
  catch(e){error.value=errorMessage(e)}
  finally{busy.value=false}
}
onMounted(()=>run(async()=>{
  await store.loadNodeTypes(true)
  candidates.value=(await flowClient.reviewPluginUpgrade({flow:base},options)).candidates
  const initial=candidates.value.find(c=>c.nodeId===props.initial.id && c.target===props.initial.target && c.enabled)
  const selected=initial ?? candidates.value.find(c=>c.recommended)
  if(selected) release.value=pin(selected)
  if(initial) toggle(initial)
}))
onUnmounted(()=>controller.abort())
function current(){
  if(controller.signal.aborted || props.blocked || !equals(FlowSchema,base,props.draft())) throw new Error('Draft changed or busy. Close and reopen the review.')
}
async function review(apply=false){
  current()
  const prior=preview.value
  preview.value=undefined
  const result=await flowClient.reviewPluginUpgrade({flow:base,selection:selection.value},options)
  current()
  if(!apply){preview.value=result;return}
  if(!prior?.review || result.review!==prior.review || result.patch.length!==selection.value.length)throw new Error('Review changed. Check the selection and grants again.')
  const draft=clone(FlowSchema,base)
  for(const item of result.patch){
    const node=draft.nodes.find(n=>n.id===item.nodeId && n.type===item.source)
    if(!node || !item.configJson) throw new Error('Invalid upgrade patch.')
    node.type=item.target
    node.configJson=item.configJson
  }
  if(!props.apply(draft))throw new Error('Draft is no longer editable.')
  toast.success('Draft updated. Test inputs and downstream expressions before publishing.')
  emit('close')
}
function safeField(kind:string,name:string){
  const descriptor=store.typeMap.get(kind)
  if(!descriptor || !/^[\w.-]{1,96}$/.test(name) || ['credential','constructor','prototype','__proto__'].includes(name) || descriptor.credentials.some(c=>c.field===name))return false
  const fields:unknown=parseConfig(descriptor.configSchemaJson).fields
  return Array.isArray(fields) && fields.some((f:unknown)=>typeof f==='object' && f!==null && 'name' in f && f.name===name && 'type' in f && f.type!=='credential' && f.type!=='password')
}
async function ask(){
  current()
  answer.value=''
  suggestions.value=[]
  const upgrades=selection.value.map(({nodeId,source,target})=>({nodeId,source,target}))
  for await (const event of assistantClient.chat({draft:{id:base.id},purpose:AssistantPurpose.PLUGIN_UPGRADE,upgrades},{...options,timeoutMs:90000})){
    current()
    if(event.status==='failed')throw new Error('Assistant unavailable. Continue manually.')
    if(!event.message)continue
    answer.value=event.message
    if(!event.expression)continue
    suggestions.value=mappings(event.expression,upgrades,edits.value,safeField)
  }
}
function accept(id:string,from:string,to:string){
  const config=parseConfig(edits.value.get(id)??'')
  if(!Object.hasOwn(config,from) || Object.hasOwn(config,to))return
  config[to]=config[from]
  delete config[from]
  edits.value.set(id,JSON.stringify(config,null,2))
  reset()
  void run(()=>review())
}
</script>
<template>
  <Sheet
    :open="true"
    @update:open="!$event && emit('close')"
  >
    <SheetContent class="flex w-full flex-col overflow-y-auto p-5 sm:max-w-2xl">
      <SheetHeader>
        <SheetTitle>Review plugin upgrades</SheetTitle>
        <SheetDescription>Changes apply together to this draft. Test behavior and output shapes before publishing. Undo restores the previous pins.</SheetDescription>
      </SheetHeader>
      <p
        v-if="error"
        role="alert"
        class="text-sm text-destructive"
      >
        {{ error }}
      </p>
      <p
        v-if="busy"
        role="status"
      >
        Checking…
      </p>
      <p v-else-if="!candidates.length">
        No other installed versions with matching exports.
      </p>
      <fieldset
        v-if="candidates.length"
        :disabled="busy"
        class="min-w-0 space-y-3 text-sm"
      >
        <label>Target release
          <select
            v-model="release"
            class="block w-full rounded-md border bg-background p-2"
            @change="edits.clear(); reset()"
          >
            <option
              disabled
              value=""
            >Choose an installed release</option>
            <option
              v-for="[key,c] in releases"
              :key="key"
              :value="key"
            >{{ c.package }} {{ c.targetVersion }} · {{ c.target.split(':').at(-1)?.slice(0,12) }} {{ c.recommended?'· newer stable':'' }}</option>
          </select>
        </label>
        <section
          v-for="c in choices"
          :key="c.nodeId"
          class="space-y-2 border-t pt-3"
        >
          <label class="flex items-center gap-2">
            <input
              type="checkbox"
              :checked="edits.has(c.nodeId)"
              :disabled="!c.enabled"
              @change="toggle(c)"
            >
            {{ c.nodeId }} · {{ c.version }} ({{ c.source.split(':').at(-1)?.slice(0,12) }}) → {{ c.targetVersion }}
            <span v-if="!c.enabled">Unavailable · check enablement</span>
          </label>
          <p class="break-all text-muted-foreground">
            {{ c.origin }} → {{ c.targetOrigin }}
          </p>
          <label v-if="edits.has(c.nodeId)">Target configuration (JSON)
            <textarea
              class="block min-h-24 w-full rounded-md border bg-background p-2 font-mono text-xs"
              :value="edits.get(c.nodeId)"
              @input="edit(c.nodeId, $event)"
            />
          </label>
        </section>
        <div
          v-for="d in preview?.diagnostics"
          :key="d.nodeId"
        >
          <strong>{{ d.nodeId }} · {{ d.status }}</strong>
          <p
            v-for="line in [...d.reasons,...d.changes]"
            :key="line"
          >
            {{ line }}
          </p>
        </div>
        <aside
          v-if="answer"
          class="space-y-2 border-l-2 pl-3"
        >
          <p>{{ answer }}</p>
          <Button
            v-for="s in suggestions"
            :key="JSON.stringify(s)"
            size="sm"
            variant="outline"
            @click="accept(s.id,s.from,s.to)"
          >
            Accept {{ s.id }}: {{ s.from }} → {{ s.to }}
          </Button>
        </aside>
        <div class="flex flex-wrap gap-2">
          <Button
            variant="outline"
            :disabled="!selection.length || blocked"
            @click="run(()=>review())"
          >
            Review selection
          </Button>
          <Button
            v-if="assistant"
            variant="outline"
            :disabled="!selection.length || blocked"
            @click="run(ask)"
          >
            Ask Flow Assistant
          </Button>
          <Button
            :disabled="!preview?.review || blocked"
            @click="run(()=>review(true))"
          >
            Apply to draft
          </Button>
        </div>
      </fieldset>
      <Button
        variant="ghost"
        @click="emit('close')"
      >
        Cancel
      </Button>
    </SheetContent>
  </Sheet>
</template>
