<script setup lang="ts">
import { useEditorTimezone } from '../timezone'
import { computed, inject, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import type { GraphQLSchema } from 'graphql'
import { Maximize2, Play, RefreshCw } from '@lucide/vue'
import { Button } from '@/components/ui/button'
import NodeEditorDialog from '@/components/NodeEditorDialog.vue'
import { useConfirm } from '@/composables/useConfirm'
import { useAuthStore } from '@/stores/auth'
import { errorMessage, flowClient } from '@/api/client'
import { mappingContext } from '../fields/mapping'
import { execute, fetchSchema } from './client'
import { operation } from './request'
import RequestEditor from './RequestEditor.vue'
import SchemaExplorer from './SchemaExplorer.vue'
import CodePane from './CodePane.vue'

const props = defineProps<{ endpoint: string; credential?: string; parameters?: unknown; nodeId: string; runId?: string }>()
const timezone = useEditorTimezone()
const body = defineModel<string>({ required: true })
const context = inject(mappingContext, undefined)
const auth = useAuthStore()
const confirm = useConfirm()
const schema = shallowRef<GraphQLSchema>()
const editor = ref<InstanceType<typeof RequestEditor>>()
const open = ref(false)
const draft = ref('')
const sample = ref('')
const response = ref<{ status: string; text: string }>()
const loading = ref(false)
const running = ref(false)
const schemaError = ref('')
const runError = ref('')
const explorer = ref(true)
const results = ref(true)
let lookup: AbortController | undefined
let run: AbortController | undefined
let preview: AbortController | undefined
const endpointValid = computed(() => {
  try {
    const u = new URL(props.endpoint)
    return ['http:', 'https:'].includes(u.protocol) && !u.username && !u.password && !u.search && !u.hash && !props.endpoint.includes('{{')
  } catch { return false }
})
function reset() {
  preview?.abort()
  lookup?.abort()
  run?.abort()
  loading.value = running.value = open.value = false
  schema.value = response.value = undefined
  schemaError.value = runError.value = sample.value = ''
}
watch([() => props.nodeId, () => props.endpoint, () => props.credential, () => auth.user?.id, () => auth.user?.tenantId, () => context?.value.flowId], reset)
onBeforeUnmount(reset)
async function load() {
  if (!endpointValid.value || loading.value) return
  lookup = new AbortController()
  const { signal } = lookup
  loading.value = true
  schemaError.value = ''
  schema.value = undefined
  const timeout = AbortSignal.timeout(42000)
  try {
    const loaded = await fetchSchema(props.endpoint, props.credential || undefined, AbortSignal.any([signal, timeout]))
    if (!signal.aborted) schema.value = loaded
  } catch (e) {
    if (!signal.aborted) schemaError.value = timeout.aborted ? 'Schema request timed out. Check the worker and retry.' : errorMessage(e)
  } finally { if (!signal.aborted) loading.value = false }
}
watch(open, visible => {
  run?.abort()
  running.value = false
  response.value = undefined
  sample.value = runError.value = ''
  draft.value = visible ? body.value : ''
  if (visible && !schema.value && !schemaError.value) void load()
}, { flush: 'sync' })
watch([draft, timezone], () => {
  preview?.abort()
  sample.value = ''
})
async function useInput() {
  if (!props.runId) return
  preview?.abort()
  preview = new AbortController()
  const { signal } = preview
  runError.value = ''
  try {
    const result = await flowClient.previewExpression({
      timezone: timezone.value.preference,
      runId: props.runId, nodeId: props.nodeId, expression: draft.value,
    }, { signal })
    const value: unknown = JSON.parse(result.resultJson)
    if (!signal.aborted) sample.value = typeof value === 'string' ? value : result.resultJson
  } catch (e) {
    if (!signal.aborted) runError.value = errorMessage(e)
  }
}
async function send() {
  if (running.value) return
  run = new AbortController()
  const { signal } = run
  running.value = results.value = true
  runError.value = ''
  response.value = undefined
  try {
    const flowId = context?.value.flowId
    if (!flowId) throw new Error('Open the node in a saved flow to run requests.')
    const request = draft.value.includes('{{') ? sample.value : draft.value
    const selected = operation(request)
    const config = { operation: 'execute', baseUrl: props.endpoint, credential: props.credential, query: props.parameters, body: request }
    if (JSON.stringify(props.parameters ?? []).includes('{{')) throw new Error('Use literal URL parameters for playground runs.')
    if (selected.operation === 'mutation' && !await confirm({
      title: 'Run mutation?', destructive: true, confirmLabel: 'Run mutation',
      message: `Send ${selected.name?.value ?? 'this mutation'} to ${props.endpoint}? This can change real data.`,
    })) return
    if (signal.aborted) return
    const result = await execute(flowId, config, signal)
    if (!signal.aborted) response.value = result
  } catch (e) {
    if (!signal.aborted) runError.value = errorMessage(e)
  } finally { if (!signal.aborted) running.value = false }
}
</script>

<template>
  <div class="min-w-0 space-y-2">
    <div class="flex flex-wrap gap-1">
      <Button
        size="sm"
        variant="outline"
        @click="open = true"
      >
        <Maximize2 /> Open playground
      </Button>
      <Button
        size="sm"
        variant="ghost"
        :disabled="loading || !endpointValid"
        @click="load"
      >
        <RefreshCw :class="{ 'animate-spin': loading }" /> {{ schema ? 'Refresh schema' : 'Load schema' }}
      </Button>
    </div>
    <p
      v-if="schemaError"
      role="alert"
      class="text-sm text-destructive"
    >
      {{ schemaError }}
    </p>
    <RequestEditor
      v-model="body"
      :schema="schema"
    />
    <NodeEditorDialog
      v-model:open="open"
      title="GraphQL playground"
      :description="endpoint || 'Set the endpoint in node parameters'"
    >
      <template #toolbar>
        <Button
          size="sm"
          variant="outline"
          :aria-pressed="explorer"
          @click="explorer = !explorer"
        >
          Schema
        </Button>
        <Button
          size="sm"
          variant="outline"
          :aria-pressed="results"
          @click="results = !results"
        >
          Response
        </Button>
        <Button
          size="sm"
          :disabled="loading || !endpointValid"
          variant="ghost"
          @click="load"
        >
          <RefreshCw :class="{ 'animate-spin': loading }" /> {{ schema ? 'Refresh schema' : 'Load schema' }}
        </Button>
        <Button
          size="sm"
          :disabled="running || !endpointValid"
          @click="send"
        >
          <Play /> {{ running ? 'Running…' : 'Run' }}
        </Button>
      </template>
      <p
        v-if="schemaError"
        class="px-3 py-2 text-sm text-destructive"
        role="alert"
      >
        {{ schemaError }}
      </p>
      <div class="flex min-h-0 flex-1 flex-col overflow-auto md:flex-row">
        <aside
          v-if="explorer"
          class="max-h-60 shrink-0 overflow-auto border-r bg-muted/30 md:max-h-none md:w-1/4 md:min-w-48 md:max-w-[45%] md:resize-x"
        >
          <SchemaExplorer
            v-if="schema"
            :schema="schema"
            @insert="(parent, field) => editor?.insert(parent, field)"
          />
          <p
            v-else
            class="p-3 text-sm text-muted-foreground"
          >
            {{ loading ? 'Reading schema…' : 'Load a schema to browse fields. You can also write a document manually.' }}
          </p>
        </aside>
        <div class="min-w-0 shrink-0 overflow-auto p-3 md:min-w-72 md:flex-1">
          <RequestEditor
            ref="editor"
            v-model="draft"
            expanded
            :schema="schema"
          />
        </div>
        <aside
          v-if="results"
          class="shrink-0 space-y-3 overflow-auto border-l p-3 text-sm md:w-1/3 md:min-w-56"
        >
          <template v-if="draft.includes('{{')">
            <p>Replace expressions with sample values in this test request. Apply keeps the original expressions.</p>
            <Button
              size="sm"
              variant="outline"
              @click="sample = draft"
            >
              Copy request for testing
            </Button>
            <Button
              v-if="runId"
              size="sm"
              variant="outline"
              @click="useInput"
            >
              Resolve with first input
            </Button>
            <p
              v-if="runId"
              class="text-xs text-muted-foreground"
            >
              {{ timezone.source }}: {{ timezone.effective }}
            </p>
            <CodePane
              v-model="sample"
              label="Test request"
              class="h-44"
            />
          </template>
          <strong>Response</strong>
          <p
            v-if="runError"
            role="alert"
            class="text-destructive"
          >
            {{ runError }}
          </p>
          <template v-else-if="response">
            <p>{{ response.status }}</p>
            <pre class="whitespace-pre-wrap break-all text-xs">{{ response.text }}</pre>
          </template>
          <p
            v-else
            class="text-muted-foreground"
          >
            {{ running ? 'Waiting for the worker…' : 'Run sends a real request and records an isolated draft run in Executions.' }}
          </p>
        </aside>
      </div>
      <template #actions>
        <span
          v-if="running"
          class="mr-auto text-xs"
        >Closing does not stop a sent request.</span>
        <Button
          variant="outline"
          @click="open = false"
        >
          Cancel
        </Button>
        <Button @click="if (body !== draft) body = draft; open = false">
          Apply to node
        </Button>
      </template>
    </NodeEditorDialog>
  </div>
</template>
