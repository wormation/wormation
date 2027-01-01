<script setup lang="ts">
import { Code, ConnectError } from '@connectrpc/connect'
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { errorMessage, versionClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { useConfirm } from '@/composables/useConfirm'
import { encodeTypedValue } from '@/lib/typedValue'
import { useAuthStore } from '@/stores/auth'
import type { GetWorkflowVariableResponse, WorkflowVariableMetadata } from '@/gen/wormation/v1/version_pb'

const props = defineProps<{ flowId?: string; flowName?: string; tenant?: boolean; picker?: boolean; readonly?: boolean }>()
const emit = defineEmits<{ use: [name: string, scope: 'tenant' | 'flow'] }>()
const auth = useAuthStore()
const confirm = useConfirm()
const open = ref(false)
const shared = ref(false)
const live = ref(false)
const search = ref('')
const rows = ref<WorkflowVariableMetadata[]>([])
const next = ref('')
const name = ref('')
const revision = ref('')
const conflict = ref<GetWorkflowVariableResponse>()
const loading = ref(false)
const saving = ref(false)
const problem = ref('')
const listProblem = ref('')
const type = ref('Text')
const text = ref('')
const dirty = ref(false)
const scope = computed(() => ({ flowId: shared.value ? undefined : props.flowId, live: live.value }))
const accessible = computed(() => shared.value ? auth.administrator : !!props.flowId)
const editable = computed(() => accessible.value && auth.editor && !props.readonly)
const context = computed(() => `${shared.value ? 'Tenant' : props.flowName || 'This flow'} · ${live.value ? 'Live runs' : 'Test runs'}`)
const valid = (s: string) => /^[A-Za-z_][A-Za-z0-9_]{0,63}$/.test(s)
const encoded = computed(() => encodeTypedValue(type.value, text.value))
const bytes = computed(() => new TextEncoder().encode(encoded.value ?? text.value).length)
const invalid = computed(() => {
  if (!valid(name.value)) return 'Use 1–64 letters, digits or underscores, starting with a letter or underscore.'
  if (!revision.value && !conflict.value && rows.value.some(r => r.name === name.value)) return 'This name already exists. Open its row to edit it.'
  if (encoded.value === undefined) return `Enter a valid ${type.value.toLowerCase()} value.`
  return bytes.value > 16384 ? 'Value exceeds 16 KiB.' : ''
})
let listing: AbortController | undefined
let reading: AbortController | undefined
let generation = 0
function reset() {
  reading?.abort()
  name.value = revision.value = text.value = problem.value = ''
  dirty.value = false
  conflict.value = undefined
  type.value = 'Text'
}
function clear() {
  generation++
  listing?.abort()
  reset()
  rows.value = []
  next.value = search.value = listProblem.value = ''
  loading.value = saving.value = false
}
onBeforeUnmount(clear)
watch([() => auth.user?.tenantId, () => auth.tenantContextStale, () => props.flowId], () => { open.value = false; clear() })
async function load(after = '') {
  listing?.abort()
  if (!open.value || !accessible.value) return
  const { signal } = listing = new AbortController()
  listProblem.value = ''
  loading.value = true
  if (!after) { rows.value = []; next.value = '' }
  try {
    const page = await versionClient.listWorkflowVariables({ scope: scope.value, search: search.value, after }, { signal })
    if (signal.aborted) return
    rows.value = after ? [...rows.value, ...page.entries] : page.entries
    next.value = page.next
  } catch (e) {
    if (!signal.aborted) listProblem.value = errorMessage(e)
  } finally { if (!signal.aborted) loading.value = false }
}
function discard() {
  return !saving.value && (!dirty.value || confirm({ title: 'Discard variable edits?', message: `Discard the draft for ${context.value} · ${name.value}?`, confirmLabel: 'Discard' }))
}
async function show(visible: boolean) {
  if (!visible && !await discard()) return
  open.value = visible
  clear()
  if (visible) { shared.value = !!props.tenant; live.value = false; await load() }
}
async function switchTo(tenant: boolean, triggered: boolean) {
  if (!await discard()) return
  clear()
  shared.value = tenant
  live.value = triggered
  await load()
}
function populate(row: GetWorkflowVariableResponse) {
  revision.value = row.revision
  const value: unknown = JSON.parse(row.valueJson)
  type.value = !row.found ? 'Text' : value === null ? 'Null' : Array.isArray(value) ? 'Array'
    : typeof value === 'string' ? 'Text' : typeof value === 'number' ? 'Number' : typeof value === 'boolean' ? 'Boolean' : 'Object'
  text.value = !row.found ? '' : typeof value === 'string' ? value : JSON.stringify(value, null, 2)
  dirty.value = false
  conflict.value = undefined
  problem.value = row.found ? '' : 'Missing. You can create this name.'
}
async function inspect(key: string, create = false) {
  if (!await discard()) return
  reset()
  if (create) {name.value = key; return}
  const { signal } = reading = new AbortController()
  try {
    const row = await versionClient.getWorkflowVariable({ scope: scope.value, name: key }, { signal })
    if (!signal.aborted) {name.value = key; populate(row)}
  } catch (e) { if (!signal.aborted) problem.value = errorMessage(e) }
}
async function save(remove = false) {
  const valueJson = encoded.value
  if (!editable.value || saving.value || (!remove && (invalid.value || valueJson === undefined))) return
  const request = { name: name.value, scope: scope.value, revision: revision.value }
  const current = generation
  if (remove && !await confirm({title: 'Delete variable?', message: `${context.value} · ${request.name}`, destructive: true, confirmLabel: 'Delete'})) return
  if (current !== generation) return
  saving.value = true
  problem.value = ''
  try {
    if (remove) {
      await versionClient.deleteWorkflowVariable(request)
      if (current === generation) reset()
    } else {
      const saved = await versionClient.setWorkflowVariable({ ...request, valueJson })
      if (current !== generation) return
      revision.value = saved.revision
      dirty.value = false
      problem.value = 'Saved.'
    }
    if (current === generation) await load()
  } catch (e) {
    if (current !== generation) return
    problem.value = errorMessage(e)
    if (ConnectError.from(e).code === Code.FailedPrecondition) {
      try {
        const latest = await versionClient.getWorkflowVariable(request)
        if (current === generation) conflict.value = latest
      } catch (err) { if (current === generation) problem.value = errorMessage(err) }
    }
  } finally { if (current === generation) saving.value = false }
}
function useName(key: string) {
  if (!valid(key) || props.readonly || saving.value || dirty.value) return
  emit('use',key,shared.value ? 'tenant' : 'flow')
  open.value = false
  clear()
}
function changeType(event: Event) {
  if (!(event.target instanceof HTMLSelectElement)) return
  type.value = event.target.value
  text.value = ({ Number: '0', Boolean: 'false', Null: 'null', Object: '{}', Array: '[]' } as Record<string,string>)[type.value] ?? ''
  dirty.value = true
}
</script>

<template>
  <Dialog
    :open="open"
    @update:open="show"
  >
    <DialogTrigger as-child>
      <Button
        type="button"
        variant="outline"
        size="sm"
        :disabled="auth.tenantContextStale"
      >
        {{ picker ? 'Manage variables' : 'Variables' }}
      </Button>
    </DialogTrigger>
    <DialogContent class="max-h-[90dvh] overflow-y-auto sm:max-w-4xl">
      <DialogHeader>
        <DialogTitle>Variables</DialogTitle>
        <DialogDescription>Environment variables are fixed when a run starts. These values can change while a run is running. Run history can show them. Never store secrets.</DialogDescription>
      </DialogHeader>
      <div class="flex flex-wrap gap-2">
        <Button
          v-if="flowId !== undefined || picker"
          variant="outline"
          :aria-pressed="!shared"
          @click="switchTo(false,live)"
        >
          This flow
        </Button>
        <Button
          variant="outline"
          :aria-pressed="shared"
          @click="switchTo(true,live)"
        >
          Tenant
        </Button>
        <Button
          v-for="lane in [false,true]"
          :key="String(lane)"
          :variant="live === lane ? 'default' : 'outline'"
          :aria-pressed="live === lane"
          @click="switchTo(shared,lane)"
        >
          {{ lane ? 'Live runs' : 'Test runs' }}
        </Button>
      </div>
      <p class="text-sm">
        {{ context }} — {{ shared ? 'All workflows can read and change tenant values.' : 'Shared across revisions of this flow only.' }} This selector does not change run routing.
      </p>
      <p
        v-if="!accessible"
        role="status"
      >
        {{ shared ? 'Only tenant administrators can manage these values directly.' : 'Save this flow before managing stored values.' }}
      </p>
      <p v-else-if="!editable">
        Read-only access
      </p>
      <div class="grid min-w-0 gap-4 md:grid-cols-2">
        <div class="min-w-0 space-y-2">
          <Input
            v-model="search"
            aria-label="Search or create variable"
            :placeholder="shared ? 'Search names, e.g. enabled' : 'Search names, e.g. cursor'"
            @update:model-value="load()"
          />
          <p
            v-if="search && !valid(search)"
            class="text-xs"
          >
            Names start with a letter or underscore and contain up to 64 letters, digits or underscores.
          </p>
          <Button
            v-if="editable && valid(search) && !rows.some(r => r.name === search)"
            size="sm"
            @click="inspect(search,true)"
          >
            Create ‘{{ search }}’
          </Button>
          <Button
            v-if="picker && !readonly && valid(search)"
            :disabled="dirty || saving"
            size="sm"
            variant="outline"
            @click="useName(search)"
          >
            Use in node: {{ search }}
          </Button>
          <p
            v-if="loading"
            role="status"
          >
            Loading…
          </p>
          <p
            v-else-if="listProblem"
            role="alert"
          >
            {{ listProblem }} <Button @click="load()">
              Retry
            </Button>
          </p>
          <p v-else-if="accessible && !rows.length">
            {{ search ? 'No matching names.' : 'No variables yet. Type a name to create one.' }}
          </p>
          <div class="max-h-72 overflow-auto">
            <button
              v-for="row in rows"
              :key="row.name"
              type="button"
              class="block w-full border-b p-2 text-left text-sm break-all hover:bg-muted focus-visible:ring-2"
              @click="inspect(row.name)"
            >
              <strong>{{ row.name }}</strong> · {{ row.kind }} · {{ row.bytes }} B
              <span class="block text-xs text-muted-foreground">{{ row.writer }} · {{ new Date(row.updatedAt).toLocaleString() }}</span>
            </button>
            <Button
              v-if="next"
              variant="ghost"
              :disabled="loading"
              @click="load(next)"
            >
              More names
            </Button>
          </div>
        </div>
        <div class="min-w-0 space-y-2">
          <p
            v-if="problem"
            role="status"
          >
            {{ problem }}
          </p>
          <template v-if="name">
            <strong class="break-all">{{ name }}</strong>
            <fieldset
              :disabled="!editable || saving"
              class="grid min-w-0 gap-2"
            >
              <select
                aria-label="Value type"
                :value="type"
                class="rounded border bg-background p-2"
                @change="changeType"
              >
                <option
                  v-for="kind in ['Text','Number','Boolean','Null','Object','Array']"
                  :key="kind"
                >
                  {{ kind }}
                </option>
              </select>
              <button
                v-if="type === 'Boolean'"
                type="button"
                role="switch"
                :aria-checked="text === 'true'"
                aria-label="Boolean value"
                class="rounded border p-2"
                @click="text = text === 'true' ? 'false' : 'true'; dirty = true"
              >
                {{ text }}
              </button>
              <code v-else-if="type === 'Null'">null</code>
              <textarea
                v-else
                v-model="text"
                :aria-label="`${type} value`"
                class="min-h-24 rounded border bg-background p-2 font-mono"
                @input="dirty = true"
              />
              <p class="text-xs">
                {{ bytes }} / 16384 bytes <span
                  role="alert"
                  class="text-destructive"
                >{{ invalid }}</span>
              </p>
              <div
                v-if="conflict"
                class="space-y-2 rounded border p-2"
              >
                Latest stored value
                <pre class="max-h-32 overflow-auto">{{ conflict.found ? conflict.valueJson : 'Missing' }}</pre>
                <Button
                  variant="outline"
                  @click="populate(conflict)"
                >
                  Reload
                </Button>
                <Button
                  variant="outline"
                  @click="revision = conflict.revision; conflict = undefined; problem = 'Review and save against the displayed revision.'"
                >
                  Keep my draft
                </Button>
              </div>
              <p class="text-xs">
                Changes affect subsequent reads immediately, independently of saving or publishing the canvas.
              </p>
              <Button
                v-if="editable"
                class="h-auto whitespace-normal break-all"
                :disabled="!!invalid || !!conflict"
                @click="save()"
              >
                Save {{ context }} · {{ name }}
              </Button>
              <Button
                v-if="editable && revision"
                class="h-auto whitespace-normal break-all"
                variant="destructive"
                :disabled="!!conflict"
                @click="save(true)"
              >
                Delete {{ context }} · {{ name }}
              </Button>
            </fieldset>
            <Button
              v-if="picker && !readonly"
              variant="outline"
              :disabled="dirty || saving"
              @click="useName(name)"
            >
              Use in node
            </Button>
          </template>
        </div>
      </div>
    </DialogContent>
  </Dialog>
</template>
