<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, shallowRef } from 'vue'
import { clone, equals } from '@bufbuild/protobuf'
import { assistantClient, errorMessage, flowClient, pluginClient } from '@/api/client'
import CredentialPicker from '@/components/CredentialPicker.vue'
import { credentialOptions } from '@/components/credentialOptions'
import { Button } from '@/components/ui/button'
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from '@/components/ui/sheet'
import { AssistantPurpose } from '@/gen/wormation/v1/assistant_pb'
import type { Credential } from '@/gen/wormation/v1/credential_pb'
import type { PluginCredentialCandidate } from '@/gen/wormation/v1/plugin_pb'
import { FlowSchema, type Flow, type PluginUpgradeCandidate, type ReviewPluginUpgradeResponse } from '@/gen/wormation/v1/flow_pb'
import { useAuthStore } from '@/stores/auth'
import { useFlowStore } from '@/stores/flows'
import { toast } from 'vue-sonner'
import { parseConfig, tryParseConfig } from './convert'
import { needsPluginApproval } from './schema'
import { mappings, safeUpgradeField, type Mapping } from './upgradeMappings'
import UpgradeReuse from './UpgradeReuse.vue'
import { useUpgradeReuse } from './useUpgradeReuse'

const props = defineProps<{
  initial: { id?: string, target?: string }
  draft: () => Flow
  blocked: boolean
  assistant: boolean
  apply: (draft: Flow) => boolean
}>()
const emit = defineEmits<{ close: [] }>()
const store = useFlowStore()
const auth = useAuthStore()
const accounts = credentialOptions()
const base = props.draft()
const originals = new Map(base.nodes.map(n => [n.id, n.configJson || '{}']))
const previousAccounts = new Map(base.nodes.map(n => {
  const id = parseConfig(n.configJson).credential
  return [n.id, typeof id === 'string' ? id : undefined]
}))
const candidates = shallowRef<PluginUpgradeCandidate[]>([])
const release = ref('')
const edits = ref(new Map<string,string>())
const selectedIds = ref(new Set<string>())
const picked = ref(new Map<string, string>())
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
const selection = computed(() => choices.value.filter(c=>selectedIds.value.has(c.nodeId)).map(c=>({
  nodeId:c.nodeId,source:c.source,target:c.target,configJson:edits.value.get(c.nodeId),
})))
const reuse = useUpgradeReuse(
  () => auth.administrator && selection.value.length ? releases.value.get(release.value) : undefined,
  () => new Set(choices.value.flatMap(c => previousAccounts.get(c.nodeId) || [])),
)

const rows = computed(() => {
  const diagnostics = new Map(preview.value?.diagnostics.map(d => [d.nodeId, d]))
  const names = new Map(accounts.credentials.value.map(c => [c.id, c.name]))
  return choices.value.map(c => {
    const selected = selectedIds.value.has(c.nodeId)
    const target = store.typeMap.get(c.target)
    const binding = selected && target?.credentials.find(field => field.field === 'credential')
    const config = selected ? tryParseConfig(edits.value.get(c.nodeId) ?? '') : undefined
    const original = previousAccounts.get(c.nodeId)
    const id = typeof config?.credential === 'string' ? config.credential : undefined
    const reuseReason = id && id === original ? reuse.reasons.value.get(id) : undefined
    const diagnostic = diagnostics.get(c.nodeId)
    // Replace only the generic fallback when the server also supplied a specific explanation.
    const reasons = diagnostic?.reasons.filter(reason => !(binding && reuseReason &&
      reason === 'Reselect credentials or approve reuse in Manage capabilities'))
    return {
      c, selected, config, binding, id, original, needsApproval: needsPluginApproval(target),
      previousName: original && names.get(original), diagnostic, reasons, reuseReason,
    }
  })
})
type Row = typeof rows.value[number]
// Selected nodes that keep an original account the target release cannot use yet.
const unlinked = computed(() => {
  const saved = new Map(accounts.credentials.value.map(c => [c.id, c]))
  const groups = new Map<string, { id: string, name: string, nodes: string[] }>()
  for (const { c, binding, id, original } of rows.value) {
    const account = id && id === original ? saved.get(id) : undefined
    if (!binding || !account?.type.startsWith('plugin:') ||
      account.linkedPluginTypes.some(type => binding.types.includes(type))) continue
    const group = groups.get(account.id) ?? { id: account.id, name: account.name, nodes: [] }
    group.nodes.push(c.nodeId)
    groups.set(account.id, group)
  }
  return [...groups.values()]
})
const reusable = computed(() => unlinked.value.flatMap(group => {
  const candidate = reuse.links.value.accounts.get(group.id)
  return candidate && !candidate.reason ? [{ ...group, candidate }] : []
}))
const targetName = computed(() => {
  const target = releases.value.get(release.value)
  return target ? `${target.package} ${target.targetVersion}` : ''
})
const invalid = computed(() => rows.value.some(row => row.selected && !row.config))
const ready = computed(() => rows.value.filter(row => row.selected && row.diagnostic?.status === 'Ready'))
const canApply = computed(() => !!preview.value?.review && selection.value.length > 0 &&
  ready.value.length === selection.value.length && preview.value.patch.length === selection.value.length)
const commonChanges = computed(() => {
  const diagnostics = preview.value?.diagnostics ?? []
  if (diagnostics.length < 2) return []
  return diagnostics[0]?.changes.filter(line => diagnostics.every(d => d.changes.includes(line))) ?? []
})

function matching(row: Row) {
  if (!row.id || picked.value.get(row.c.nodeId) !== row.id || !row.original || row.id === row.original) return []
  return rows.value.filter(other => other.binding && other.c.target === row.c.target &&
    other.original === row.original && other.id === row.original)
}

function replaceConnection(rowsToChange: Row[], id?: string) {
  if (busy.value || props.blocked) return
  for (const { c, config } of rowsToChange) {
    if (!config) continue
    edits.value.set(c.nodeId, JSON.stringify({ ...config, credential: id }, null, 2))
    if (id) picked.value.set(c.nodeId, id)
    else picked.value.delete(c.nodeId)
  }
  reset()
  if (!invalid.value) void run(() => review())
}

function choose(row: Row, credential?: Credential) {
  if (credential || (row.binding && !row.binding.required)) replaceConnection([row], credential?.id)
}

function reviewReady() {
  selectedIds.value = new Set(ready.value.map(row => row.c.nodeId))
  reset()
  void run(() => review())
}

async function grantReuse(candidate: PluginCredentialCandidate, approval: { acknowledgeUnsigned: boolean, routeReview: string, moveHere: boolean }) {
  if (busy.value) return
  const { installation } = reuse.links.value
  let granted = false
  await run(async () => {
    try {
      await pluginClient.reviewPluginCredentials({
        installation, acknowledgeUnsigned: approval.acknowledgeUnsigned,
        changes: [{
          id: candidate.id, targetType: candidate.targetType, revision: candidate.revision,
          grant: true, routeReview: approval.routeReview, moveHere: approval.moveHere,
        }],
      }, options)
      granted = true
    } catch (failure) {
      // Never retry with an acknowledgement for a review that may have changed.
      reuse.refresh()
      throw failure
    }
  })
  if (!granted || controller.signal.aborted) return
  toast.success(`${candidate.name} is now available to ${targetName.value}.`)
  refreshConnections()
}

function refreshConnections() {
  reset()
  picked.value.clear()
  reuse.refresh()
  void run(async () => {
    await Promise.all([store.loadNodeTypes(true), accounts.refresh()])
    if (!invalid.value) await review()
  })
}
function reset(){
  preview.value=undefined
  answer.value=''
  suggestions.value=[]
  error.value=''
}
function toggle(c:PluginUpgradeCandidate){
  reset()
  if (selectedIds.value.delete(c.nodeId)) return
  selectedIds.value.add(c.nodeId)
  if (!edits.value.has(c.nodeId)) edits.value.set(c.nodeId, originals.get(c.nodeId) ?? '{}')
}
function edit(id: string, event: Event) {
  if (!(event.currentTarget instanceof HTMLTextAreaElement)) return
  edits.value.set(id, event.currentTarget.value)
  picked.value.delete(id)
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
  const requested = selection.value
  const result=await flowClient.reviewPluginUpgrade({flow:base,selection:requested},options)
  current()
  if (requested !== selection.value) throw new Error('Selection changed. Review again.')
  if(!apply){preview.value=result;return}
  if(!prior?.review || result.review!==prior.review || result.patch.length!==requested.length)throw new Error('Review changed. Check the selection and grants again.')
  const expected = new Map(requested.map(item => [item.nodeId, item]))
  const draft=clone(FlowSchema,base)
  for(const item of result.patch){
    const choice = expected.get(item.nodeId)
    if (!choice || choice.source !== item.source || choice.target !== item.target) throw new Error('Invalid upgrade patch.')
    expected.delete(item.nodeId)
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
  return safeUpgradeField(store.typeMap.get(kind), name)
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
        <SheetDescription>Select nodes to upgrade together. Apply makes one undoable change to this draft.</SheetDescription>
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
        <label class="block">Target release
          <select
            v-model="release"
            class="block w-full rounded-md border bg-background p-2"
            @change="selectedIds.clear(); edits.clear(); picked.clear(); reset()"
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
        <div
          v-if="rows.some(row => row.binding)"
          class="space-y-1 text-xs text-muted-foreground"
        >
          <p>Choose a connection with the access each operation needs.</p>
          <p v-if="auth.administrator">
            To change access for other accounts, open <a
              href="/plugins"
              target="_blank"
              rel="noopener"
              class="underline"
            >Plugins → Manage capabilities</a>, then refresh connections.
          </p>
          <Button
            variant="link"
            class="h-auto p-0 text-xs"
            :disabled="blocked"
            @click="refreshConnections"
          >
            Refresh connections
          </Button>
        </div>
        <template v-if="auth.administrator">
          <UpgradeReuse
            v-for="account in reusable"
            :key="account.id"
            :candidate="account.candidate"
            :nodes="account.nodes"
            :target="targetName"
            :signer="reuse.links.value.signer"
            :disabled="busy || blocked"
            @grant="grantReuse(account.candidate, $event)"
          />
        </template>
        <p
          v-for="account in auth.administrator ? [] : unlinked"
          :key="account.id"
          class="rounded-lg border p-3"
        >
          To keep {{ account.name }} for {{ account.nodes.join(', ') }}, ask an administrator to review its reuse
          with {{ targetName }}. Then choose Refresh connections.
        </p>
        <section
          v-for="row in rows"
          :key="row.c.target + row.c.nodeId"
          class="space-y-2 rounded-lg border p-3"
        >
          <div class="flex flex-wrap items-center justify-between gap-2">
            <label class="flex flex-wrap items-center gap-2">
              <input
                type="checkbox"
                :checked="row.selected"
                :disabled="!row.c.enabled"
                @change="toggle(row.c)"
              >
              <strong class="break-all">{{ row.c.nodeId }}</strong>
              <span class="text-xs text-muted-foreground">{{ row.c.version }} ({{ row.c.source.split(':').at(-1)?.slice(0,12) }}) → {{ row.c.targetVersion }}</span>
              <span v-if="!row.c.enabled">Unavailable · check enablement</span>
            </label>
            <strong
              v-if="row.diagnostic"
              class="text-xs"
              :class="row.diagnostic.status === 'Ready' ? 'text-foreground' : 'text-destructive'"
            >{{ row.diagnostic.status }}</strong>
          </div>
          <p class="break-all text-xs text-muted-foreground">
            <template v-if="row.c.origin === row.c.targetOrigin">
              {{ !row.c.origin || row.c.origin === 'Unknown' ? 'Origin unavailable for both releases' : `Origin: ${row.c.origin}` }}
            </template>
            <template v-else>
              Origin: {{ row.c.origin }} → {{ row.c.targetOrigin }}
            </template>
          </p>
          <template v-if="row.selected">
            <p
              v-for="reason in row.reasons"
              :key="reason"
              class="text-sm text-destructive"
            >
              {{ reason }}
            </p>
            <div
              v-if="row.binding && row.config"
              class="space-y-1"
            >
              <label :for="`upgrade-${row.c.nodeId}`">
                Target connection
                <span
                  v-if="row.previousName"
                  class="text-xs text-muted-foreground"
                >· Previously {{ row.previousName }}</span>
              </label>
              <CredentialPicker
                :input-id="`upgrade-${row.c.nodeId}`"
                :shared-options="accounts"
                :types="row.binding.types"
                :needs-approval="row.needsApproval"
                :anonymous="!row.binding.required"
                :disabled="busy || blocked"
                :model-value="row.id"
                :unavailable-message="row.reuseReason
                  ? `Cannot reuse this account: ${row.reuseReason}.`
                  : 'This release cannot use the selected connection.'"
                @picked="choose(row, $event)"
                @edited="reset"
              />
              <Button
                v-if="matching(row).length"
                size="sm"
                variant="outline"
                class="h-auto max-w-full whitespace-normal text-left"
                :disabled="blocked"
                @click="replaceConnection(matching(row), row.id)"
              >
                Use this connection for {{ matching(row).map(other => other.c.nodeId).join(', ') }}
              </Button>
            </div>
            <p
              v-if="!row.config"
              role="alert"
              class="text-destructive"
            >
              Enter a valid JSON object in Advanced configuration.
            </p>
            <details v-if="row.diagnostic?.changes.some(line => !commonChanges.includes(line))">
              <summary class="cursor-pointer">
                Release changes
              </summary>
              <p
                v-for="line in row.diagnostic.changes.filter(line => !commonChanges.includes(line))"
                :key="line"
                class="pl-4 text-muted-foreground"
              >
                {{ line }}
              </p>
            </details>
            <details>
              <summary class="cursor-pointer text-xs text-muted-foreground">
                Advanced configuration
              </summary>
              <label>Target configuration (JSON)
                <textarea
                  class="block min-h-24 w-full rounded-md border bg-background p-2 font-mono text-xs"
                  :value="edits.get(row.c.nodeId)"
                  @input="edit(row.c.nodeId, $event)"
                />
              </label>
            </details>
          </template>
        </section>
        <details v-if="commonChanges.length">
          <summary class="cursor-pointer">
            Release changes for all selected nodes
          </summary>
          <p
            v-for="line in commonChanges"
            :key="line"
            class="pl-4 text-muted-foreground"
          >
            {{ line }}
          </p>
        </details>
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
        <p
          v-if="preview"
          role="status"
        >
          {{ ready.length }} of {{ selection.length }} selected nodes ready.
          <span v-if="!preview.review">Resolve the issues above or deselect affected nodes.</span>
        </p>
        <div class="sticky bottom-0 flex flex-wrap gap-2 border-t bg-background py-3">
          <Button
            v-if="ready.length && ready.length < selection.length"
            variant="outline"
            :disabled="blocked"
            @click="reviewReady"
          >
            Review ready nodes only ({{ ready.length }})
          </Button>
          <Button
            variant="outline"
            :disabled="!selection.length || blocked || invalid"
            @click="run(()=>review())"
          >
            Review selection
          </Button>
          <Button
            v-if="assistant"
            variant="outline"
            :disabled="!selection.length || blocked || invalid"
            @click="run(ask)"
          >
            Ask Flow Assistant
          </Button>
          <Button
            :disabled="!canApply || blocked"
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
