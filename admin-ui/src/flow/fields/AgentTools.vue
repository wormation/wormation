<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { credentialClient, errorMessage } from '@/api/client'
import CredentialPicker from '@/components/CredentialPicker.vue'
import SkillDiff from '@/components/ai/SkillDiff.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { entries, record } from './agentLibrary'
import SubflowField from './SubflowField.vue'
import SubflowInputSchemaField from './SubflowInputSchemaField.vue'

type Row = Record<string, unknown>
type Remote = { name: string; description: string; schema: Row; alias: string; selected: boolean }
const props = defineProps<{ nodeId: string; tools: Row[]; skills: Row[]; readonly?: boolean; httpCredentials?: string[] }>()
const emit = defineEmits<{ change: [value: Row[]] }>()
const editing = ref<number>()
const kind = ref<'http' | 'flow' | 'mcp'>('flow')
const name = ref('')
const description = ref('')
const schema = ref<unknown>()
const automatic = ref(false)
const reviewed = ref(new Set<number>())
watch(() => props.tools, async (tools,_,cleanup) => {
  const controller = new AbortController()
  cleanup(()=>controller.abort())
  reviewed.value = new Set()
  const groups = new Map<string,Row[]>()
  for (const t of tools.slice(0,16)) {
    if (t.kind !== 'mcp' || typeof t.credential !== 'string' || t.pinned!==true) continue
    const list=groups.get(t.credential) ?? []
    list.push({ name:t.remoteTool, description:t.description, schema:t.schema })
    groups.set(t.credential,list)
  }
  await Promise.all([...groups].map(async ([credentialId,list]) => {
    try {
      const { automatic }=await credentialClient.getMcpPolicy({credentialId,toolsJson:JSON.stringify(list)},{signal:controller.signal})
      if (!controller.signal.aborted) tools.forEach((t,index)=>{
        if(t.credential===credentialId && t.pinned===true && typeof t.remoteTool==='string' && automatic.includes(t.remoteTool)) reviewed.value.add(index)
      })
    } catch { /* Missing or unreadable policy always asks. */ }
  }))
}, {immediate:true})
const url = ref('')
const method = ref('POST')
const flowId = ref<string>()
const credential = ref<string>()
const remote = ref<Remote[]>()
const error = ref('')
const busy = ref(false)
const used = computed(() => props.tools.length + Number(!!props.skills.length))
const original = computed(() => editing.value === undefined ? undefined : props.tools[editing.value])
const text = (value: unknown) => typeof value === 'string' ? value : ''
watch([credential,kind], () => { remote.value = undefined; error.value = '' })

function start(index: number) {
  const tool = props.tools[index]
  editing.value = index
  kind.value = tool?.kind === 'mcp' || tool?.kind === 'http' ? tool.kind : 'flow'
  name.value = text(tool?.name)
  description.value = text(tool?.description)
  schema.value = tool?.schema ?? { type: 'object' }
  automatic.value = tool?.previewAutomatic===true
  url.value = text(tool?.url)
  method.value = text(tool?.method) || 'POST'
  flowId.value = text(tool?.flowId) || undefined
  credential.value = text(tool?.credential) || undefined
  remote.value = undefined
  error.value = ''
}

async function discover() {
  const credentialId = credential.value
  error.value = ''
  busy.value = true
  try {
    const { toolsJson } = await credentialClient.discoverMcpTools({ credentialId })
    if (credential.value !== credentialId) return
    remote.value = entries(toolsJson).flatMap(t => {
      if (typeof t.name !== 'string' || !record(t.schema) || t.schema.type !== 'object') return []
      const current = original.value?.remoteTool === t.name
      return [{ name:t.name, description:text(t.description), schema:t.schema,
        alias: current ? name.value : t.name.replace(/[^\w-]/g, '_').slice(0,64), selected:current }]
    })
  } catch (e) { error.value = errorMessage(e) }
  finally { busy.value = false }
}

function save() {
  const index = editing.value
  if (index === undefined || props.readonly) return
  const next = [...props.tools]
  let additions: Row[]
  if (kind.value === 'mcp') {
    const chosen = remote.value?.filter(t => t.selected) ?? []
    if (!credential.value || !chosen.length || (original.value && chosen.length !== 1)) {
      error.value = original.value ? 'Select one remote tool to replace this binding.' : 'Select at least one remote tool.'
      return
    }
    additions = chosen.map(t => ({ ...original.value, kind:'mcp', name:t.alias, description:t.description,
      schema:t.schema, credential:credential.value, remoteTool:t.name, pinned:true }))
  } else {
    if (kind.value === 'flow' ? !flowId.value : !url.value.trim()) {
      error.value = kind.value === 'flow' ? 'Choose a sub-flow.' : 'Enter an HTTP URL.'
      return
    }
    const action = kind.value === 'flow' ? { flowId:flowId.value } : { method:method.value, url:url.value, credential:credential.value }
    additions = [{ ...original.value, ...action, kind:kind.value, name:name.value, description:description.value, schema:schema.value,previewAutomatic:automatic.value || undefined }]
  }
  next.splice(index,original.value ? 1 : 0,...additions)
  if (next.length + Number(!!props.skills.length) > 16) { error.value = 'No tool slots left. Skills reserve one slot.'; return }
  const names = next.map(t => text(t.name))
  if (names.some(n => !/^[\w-]{1,64}$/.test(n) || n === 'load_skill') || new Set(names).size !== names.length) {
    error.value = 'Use unique tool names with 1–64 letters, digits, underscores or hyphens. load_skill is reserved.'
    return
  }
  emit('change', next)
  editing.value = undefined
}
</script>
<template>
  <p class="text-xs text-muted-foreground">
    {{ used }} / 16 tool slots used{{ skills.length ? ' (including load_skill)' : '' }}
  </p>
  <article
    v-for="(tool,i) in tools"
    :key="i"
    class="space-y-1 rounded-md border p-3 wrap-anywhere"
  >
    <strong>{{ tool.name }}</strong> · {{ tool.kind === 'flow' ? 'Sub-flow' : tool.kind === 'http' ? 'HTTP request' : tool.remoteTool }}
    <p v-if="tool.kind === 'mcp' && !tool.pinned">
      Unpinned MCP tool
    </p>
    <p class="text-muted-foreground">
      {{ tool.description }}
    </p>
    <p class="text-xs">
      Preview: {{ (tool.kind==='mcp' ? reviewed.has(i) : tool.previewAutomatic===true) ? 'Automatic' : 'Ask first' }}
    </p>
    <div
      v-if="!readonly && editing === undefined"
      class="flex gap-2"
    >
      <Button
        variant="outline"
        size="sm"
        @click="start(i)"
      >
        Edit tool
      </Button>
      <Button
        variant="ghost"
        size="sm"
        @click="emit('change', tools.filter((_, n) => n !== i))"
      >
        Remove
      </Button>
    </div>
  </article>
  <template v-if="!readonly">
    <Button
      v-if="editing === undefined"
      variant="outline"
      :disabled="used >= 16"
      @click="start(tools.length)"
    >
      Add tool
    </Button>
    <div
      v-else
      class="grid min-w-0 gap-3 rounded-md border p-3"
    >
      <label v-if="!original">Tool type
        <select
          v-model="kind"
          class="w-full rounded-md border bg-background p-2"
          @change="credential = undefined"
        >
          <option value="flow">Sub-flow</option><option value="http">HTTP request</option><option value="mcp">MCP tool</option>
        </select>
      </label>
      <template v-if="kind === 'mcp'">
        <CredentialPicker
          v-model="credential"
          :input-id="`${nodeId}-mcp`"
          :types="['mcpServer']"
          :disabled="busy"
        />
        <Button
          variant="outline"
          :disabled="busy || !credential"
          @click="discover"
        >
          Find tools
        </Button>
        <p v-if="remote && !remote.length">
          No tools with object parameters available.
        </p>
        <div
          v-for="t in remote"
          :key="t.name"
          class="space-y-1 border-t pt-2 wrap-anywhere"
        >
          <label><input
            v-model="t.selected"
            type="checkbox"
          > {{ t.name }}</label>
          <p class="text-xs text-muted-foreground">
            {{ t.description }}
          </p>
          <details>
            <summary>Input schema</summary>
            <pre class="whitespace-pre-wrap">{{ JSON.stringify(t.schema, null, 2) }}</pre>
          </details>
          <SkillDiff
            v-if="original && t.selected"
            :before="JSON.stringify([original.remoteTool,original.description,original.schema], null, 2)"
            :after="JSON.stringify([t.name,t.description,t.schema], null, 2)"
          />
          <Input
            v-if="t.selected"
            v-model="t.alias"
            :aria-label="`Alias for ${t.name}`"
          />
        </div>
      </template>
      <template v-else>
        <label>Tool name<Input v-model="name" /></label>
        <label>Description<Input v-model="description" /></label>
        <SubflowField
          v-if="kind === 'flow'"
          :node-id="nodeId"
          :input-id="`${nodeId}-flow`"
          :flow-id="flowId"
          hide-mapping
          @update:flow-id="flowId = $event"
        />
        <template v-else>
          <label>Method <select
            v-model="method"
            class="rounded-md border bg-background p-1"
          ><option>GET</option><option>POST</option></select></label>
          <label>URL<Input
            v-model="url"
            type="url"
          /></label>
          <CredentialPicker
            v-model="credential"
            :input-id="`${nodeId}-http`"
            :types="httpCredentials ?? []"
            :base-url="url"
            anonymous
          />
        </template>
        <SubflowInputSchemaField
          v-if="kind === 'http'"
          v-model="schema"
          structured
          :input-id="`${nodeId}-parameters`"
        />
        <label>Preview policy
          <select
            v-model="automatic"
            class="rounded-md border bg-background p-1"
          >
            <option :value="false">Ask first</option><option :value="true">Automatic</option>
          </select>
        </label>
        <p class="text-xs text-muted-foreground">
          Normal runs always call this tool directly. <template v-if="kind==='flow'">
            Once allowed, the whole sub-flow runs without further questions.
          </template>
        </p>
      </template>
      <p
        v-if="error"
        role="alert"
        class="text-destructive"
      >
        {{ error }}
      </p>
      <div class="flex gap-2">
        <Button
          size="sm"
          :disabled="busy"
          @click="save"
        >
          {{ original ? 'Save tool' : kind === 'mcp' ? 'Allow selected tools' : 'Allow tool' }}
        </Button>
        <Button
          size="sm"
          variant="outline"
          @click="editing = undefined"
        >
          Cancel
        </Button>
      </div>
    </div>
  </template>
</template>
