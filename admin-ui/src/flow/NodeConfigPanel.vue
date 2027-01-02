<script setup lang="ts">
import { Info, Maximize2, TriangleAlert } from '@lucide/vue'
import { computed, defineAsyncComponent, inject, nextTick, provide, ref, useTemplateRef, watch } from 'vue'
import { agentPreview } from './preview'
import { toast } from 'vue-sonner'
import FormFieldRow from '@/components/FormFieldRow.vue'
import NodeEditorDialog from '@/components/NodeEditorDialog.vue'
import LogPreview from './fields/LogPreview.vue'
import KvKeyPicker from './fields/KvKeyPicker.vue'
import KvValueInput from '@/components/KvValueInput.vue'
import { encodeKvValue, kvHint, kvPreviewIssue, kvText, kvTypes } from '@/lib/kvValue'
import { fixedValue, isExpression } from './fields/expressionValue'
import { mappingContext } from './fields/mapping'
import { expressionInputPage } from './dataMapping'
import { changeMode, loopContext, loopFields } from './iteration'

import SegmentedControl from '@/components/SegmentedControl.vue'
import JsonTextarea from '@/components/JsonTextarea.vue'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { errorMessage, flowClient } from '@/api/client'
import { useConfirm } from '@/composables/useConfirm'
import { ModelListPurpose, type Credential } from '@/gen/wormation/v1/credential_pb'
import { forgeProviders } from '@/lib/forgeCredentials'
import type { NodeType } from '@/gen/wormation/v1/flow_pb'
import InternalTableNodeConfig from '@/tables/InternalTableNodeConfig.vue'

import FieldInput from './fields/FieldInput.vue'
import PluginOptions from './fields/PluginOptions.vue'
import RemotePathField from './fields/RemotePathField.vue'
import ScheduleField from './fields/ScheduleField.vue'
import MergeFields from './fields/MergeFields.vue'
import PackageEntryField from './fields/PackageEntryField.vue'
import ExpressionButton from './fields/ExpressionButton.vue'
import ApprovalEditor from './fields/ApprovalEditor.vue'
import ScreenTextRules from './fields/ScreenTextRules.vue'
import QuestionsField from './fields/QuestionsField.vue'
import ExpressionModeField from './fields/ExpressionModeField.vue'
import GrpcDefinitionField from './fields/GrpcDefinitionField.vue'
import McpToolField from './fields/McpToolField.vue'
import SubflowField from './fields/SubflowField.vue'
import SubflowInputSchemaField from './fields/SubflowInputSchemaField.vue'
import AiModelField from './fields/AiModelField.vue'
import DatabaseCatalogPicker from './fields/DatabaseCatalogPicker.vue'
import DatabaseSelectField from './fields/DatabaseSelectField.vue'
import DatabaseWriteField from './fields/DatabaseWriteField.vue'
import CredentialPicker from '@/components/CredentialPicker.vue'
import { type Config, type Field, changeChoice, editorFields, fields, filteredField, inputPorts, isPlugin, isPluginOption, isVisible, mappedPath, missingValue, needsPluginApproval, parameterExpression, setParameterExpression } from './schema'
import { hasPluginSelections, updatePluginSelections } from './pluginSelections'
import { conversationSessionKey } from './workflowChat'
import PluginChoices from './fields/PluginChoices.vue'
import PluginColumnMapping from './fields/PluginColumnMapping.vue'
import { linkRole } from './links'

const JavascriptField = defineAsyncComponent(() => import('./fields/JavascriptField.vue'))
const SqlField = defineAsyncComponent(() => import('./fields/SqlField.vue'))
const WorkflowVariables = defineAsyncComponent(() => import('@/components/WorkflowVariables.vue'))
const DatabaseArguments = defineAsyncComponent(() => import('./fields/DatabaseArguments.vue'))
const GraphqlField = defineAsyncComponent(() => import('./graphql/GraphqlField.vue'))
const AgentLibrary = defineAsyncComponent(() => import('./fields/AgentLibrary.vue'))
const AgentPreview = defineAsyncComponent(() => import('./AgentPreview.vue'))
const preview = {available:ref(false), open:ref(false), drafts:ref<string[]>([]) }
provide(agentPreview,preview)
const AgentResult = defineAsyncComponent(() => import('./fields/AgentResult.vue'))
const AgentLimits = defineAsyncComponent(() => import('./fields/AgentLimits.vue'))
const DocumentFlow = defineAsyncComponent(() => import('./fields/DocumentFlow.vue'))
const MappingEditor = defineAsyncComponent(() => import('./fields/MappingEditor.vue'))
const StickyNoteEditor = defineAsyncComponent(() => import('./fields/StickyNoteEditor.vue'))
const documentOpen = ref(false)

import { lookupMode } from './cache'

const props = defineProps<{ nodeId: string; nodeName?: string; nodeType?: NodeType; compiling?: boolean; config: Config; readonly?: boolean; runId?: string; workflowChatInput?: boolean; inputCount?: number; configError?: string; codeLine?: number; codeError?: string }>()
const emit = defineEmits<{ 'update:config': [Config]; 'code-line-shown': []; 'flush-note': []; 'use-inline-loop': [] }>()
const confirm = useConfirm()

const loops = inject(loopContext, undefined)
const loopV2 = computed(() => props.nodeType?.type === 'core.loop' && props.nodeType.behaviorVersion === 2)
function changeTimeout(event: Event, update: (value: number) => void) {
  const control = event.target
  if (control instanceof HTMLSelectElement && !control.value) {
    document.getElementById(`${props.nodeId}-timeoutSeconds`)?.focus()
  } else if (control instanceof HTMLSelectElement || control instanceof HTMLInputElement) {
    update(Number(control.value))
  }
}
const mappingText = ref('')
watch([() => props.nodeId, () => props.config.nextInput], ([, mapping]) => {
  if (!loopV2.value) return
  mappingText.value = typeof mapping === 'string' ? mapping : JSON.stringify(mapping, null, 2) ?? ''
}, { immediate: true })
function updateMapping(text: string) {
  mappingText.value = text
  let mapping: unknown
  if (text.trim()) {
    try { mapping = JSON.parse(text) } catch { mapping = text }
  }
  change({ nextInput: mapping })
}
const source = computed(() => loopV2.value ? loops?.source(props.nodeId) : undefined)
const codeMode = computed(() => parameterExpression(props.config, 'mode') !== undefined
  ? 'dynamic' : value('mode') === 'each' ? 'each' : 'all')
const codeModes = [{ value: 'all', label: 'All items' }, { value: 'each', label: 'Each item' }]
const all = computed(() => loopV2.value ? loopFields(fields(props.nodeType), props.config, source.value) : editorFields(props.nodeType))
const plugin = computed(() => isPlugin(props.nodeType))
const screening = computed(() => props.nodeType?.type === 'core.screenText'
  && all.value.some(field => field.name === 'rules' && field.widget === 'screenTextRules'))
const needsApproval = computed(() => needsPluginApproval(props.nodeType))
const touched = ref(new Set<string>())
watch([() => props.nodeId, () => props.nodeType?.type], () => touched.value.clear())

function fieldError(field: Field) {
  const selection = value(field.name)
  if (isKv.value && field.name === 'value' && kvKind.value !== 'auto'
    && selection !== undefined && !isExpression(selection)
    && encodeKvValue(kvKind.value, kvText(fixedValue(selection))) === undefined) {
    return kvHint(kvKind.value)
  }
  if (plugin.value && field.widget === 'columnMapping' && touched.value.has(field.name)
    && field.matchOperation && field.matchOperation === props.config.operation
    && (!Array.isArray(selection) || !selection.some((row: unknown) =>
      row && typeof row === 'object' && 'match' in row && row.match === true
      && 'value' in row && typeof row.value === 'string' && row.value.trim()))) {
    return 'Choose a column to match on and map its value.'
  }
  if (plugin.value && (field.dependsOn || all.value.some(f => f.dependsOn === field.name))
    && selection != null && !field.options?.some(o => !o.disabled && o.value === selection)) {
    return `Saved ${field.label} is unavailable. Choose a valid option.`
  }
  if (plugin.value && !props.readonly && touched.value.has(field.name) && missingValue(field, value(field.name), props.config)) {
    return `${field.label || field.name} is required.`
  }
}

async function validateForTest() {
  if (!plugin.value || props.readonly) return true
  if (showJson.value && jsonError.value) return false
  for (const field of visible.value) touched.value.add(field.name)
  const first = visible.value.find(fieldError)
  if (!first) return true
  showJson.value = false
  await nextTick()
  document.getElementById(`${props.nodeId}-${first.name}`)?.focus()
  return false
}
defineExpose({ validateForTest })
const scheduleZone = computed(() => props.nodeType?.type === 'trigger.cron' ? all.value.find(f => f.widget === 'timezone') : undefined)
const graphql = computed(() => props.nodeType?.type === 'integration.graphql' && !props.readonly && parameterExpression(props.config, 'body') === undefined)
const credentialRevision = ref(0)
const pickers = useTemplateRef<InstanceType<typeof CredentialPicker>[]>('pickers')
const lookupPicker = computed(() => pickers.value?.find(picker =>
  picker.editableOAuthId && picker.editableOAuthId === props.config.credential))
function updatePlugin(next: Config, edited: string, fromPicker = false) {
  emit('update:config', updatePluginSelections(all.value, props.config, next, edited, fromPicker))
}

function editedCredential() {
  credentialRevision.value++
  if (hasPluginSelections(props.config)) updatePlugin({ ...props.config }, 'credential')
}
const isMerge = computed(() => props.nodeType?.type === 'core.merge')
const isKv = computed(() => props.nodeType?.type === 'core.kvStore')
const kvKind = computed(() => typeof props.config.valueType === 'string' ? props.config.valueType : 'auto')
const freshSet = ref(false)
watch(() => props.nodeId, () => { freshSet.value = false })
function pickKey(key: string, type: string) {
  const suggest = freshSet.value && props.config.operation === 'set' && props.config.value === undefined && kvTypes.has(type)
  change(suggest ? { key, valueType: type } : { key })
}
const visibilityConfig = computed(() => isMerge.value
  ? { ...props.config, combineInputCount: inputPorts(props.nodeType, props.config).length }
  : props.config)
const visible = computed(() => all.value
  .filter(f => f.widget !== 'decisionRoute' && f.widget !== 'decisionMinimum' && f.widget !== 'decisionField')
  .filter(f => f.widget !== 'agentRepair' && f.widget !== 'agentLimit' && f.widget !== 'grpcMethod')
  .filter(f => !(scheduleZone.value && (f.name === 'expression' || f === scheduleZone.value)))
  .filter(f => !(graphql.value && f.name === 'operation'))
  .filter((f) => f.type !== 'subflowMapping' && isVisible(f, visibilityConfig.value, all.value))
  .map((field) => isMerge.value && field.name === 'branch'
    ? { ...field, options: field.options?.slice(0, inputPorts(props.nodeType, props.config).length) }
    : plugin.value ? filteredField(field, props.config, all.value) : field))
const optionFields = computed(() => plugin.value ? visible.value.filter(isPluginOption) : [])
const regularFields = computed(() => optionFields.value.length ? visible.value.filter(f => !isPluginOption(f)) : visible.value)

function value(name: string) {
  if (isKv.value && name === 'valueType') return kvKind.value
  if (props.nodeType?.type === 'core.network' && name === 'port' && props.config.operation === 'tls') {
    return props.config.port ?? 443
  }
  const spec = all.value.find(f => f.name === name)
  if (spec?.dependsOn && props.config[name] === null) return undefined
  const configured = props.config[name] ?? spec?.default
  if (isMerge.value && (name === 'inputCount' || name === 'combineInputCount' || name === 'branch')
    && (typeof configured === 'number' || (typeof configured === 'string' && /^\d+$/.test(configured)))) {
    return String(Number(configured))
  }
  return configured
}

function stringValue(name: string): string | undefined {
  const selection = value(name)
  return typeof selection === 'string' ? selection : undefined
}

const canSetChatMemory = computed(() => {
  const key = value('sessionKey')
  return props.workflowChatInput && props.nodeType?.type === 'ai.agent' && !props.readonly
    && (key === undefined || key === '') && parameterExpression(props.config, 'sessionKey') === undefined
})

const batchPreview = computed(() => {
  const size = Number(value('batchSize'))
  const pause = Number(value('batchPauseMs'))
  if (!Number.isInteger(size) || size < 1 || size > 1000 || !Number.isInteger(pause) || pause < 0 || pause > 5000) return
  const concurrent = value('batching') === 'parallel' ? Math.min(size, Number(value('batchConcurrency'))) : 1
  const batches = props.inputCount === undefined ? undefined : Math.ceil(props.inputCount / size)
  const pauses = batches === undefined ? 0 : Math.max(0, batches - 1)
  return { concurrent, batches, pauses, seconds: pauses * pause / 1000 }
})

function set(name: string, v: unknown) {
  if (isKv.value) {
    if (name === 'operation' && v === 'set' && props.config.operation !== 'set'
      && props.config.value === undefined && props.config.valueType === undefined) {
      freshSet.value = true
      change({ operation: 'set', valueType: 'text' })
      return
    }
    if (name === 'valueType' || name === 'value') freshSet.value = false
  }
  if (props.nodeType?.type === 'core.transformText' && props.nodeType.behaviorVersion === 2
    && ((name === 'language' && v === '') || (name === 'operation' && v !== 'slug'))) {
    const next = { ...props.config, [name]: v }
    delete next.language
    emit('update:config', next)
    return
  }
  if (plugin.value && v !== value(name) && all.value.some(f => f.dependsOn === name || f.confirmationFor === name)) {
    const next = changeChoice(all.value, props.config, name, v)
    for (const field of all.value) {
      if (field.dependsOn && next[field.name] === null) touched.value.add(field.name)
    }
    updatePlugin(next, name)
    return
  }
  if (plugin.value && v !== value(name)) {
    updatePlugin({ ...props.config, [name]: v }, name)
    return
  }
  if (loopV2.value && name === 'mode' && v !== value(name)) {
    emit('update:config', changeMode(props.config, v, source.value))
    return
  }
  if (loopV2.value && name === 'source' && v === source.value?.source) {
    emit('update:config', changeMode(props.config, 'pagination', source.value))
    return
  }
  if (database.value && name === 'operation' && v !== value(name) && (v === 'update' || v === 'delete')) {
    let next: Config = { ...props.config, operation: v }
    for (const key of ['filters', 'filterMatch', 'writeFields', 'values']) {
      delete next[key]
      next = setParameterExpression(next, key)
    }
    emit('update:config', next)
    return
  }
  if (props.nodeType?.type === 'core.http' && name === 'batching' && v === 'parallel' && value('batching') === 'off') {
    change({ batching: v, batchSize: value('batchSize') === 1 ? 5 : value('batchSize') })
    return
  }
  if (props.nodeType?.type === 'core.parseDocument' && name === 'targetFormat' && v === 'xml'
    && props.config.format === 'xml' && !props.config.targetXmlShape) {
    change({ targetFormat: v, targetXmlShape: props.config.outputFormat ?? 'values' })
    return
  }
  emit('update:config', { ...props.config, [name]: v })
}

function change(patch: Partial<Config>) {
  emit('update:config', { ...props.config, ...patch })
}

const database = computed(() => all.value.some((field) => field.type === 'databaseTarget'))
const databaseCredential = ref<{ id: string; database?: string }>()
function resolveDatabase(field: string, credential?: Credential) {
  if (field !== 'credential' || !dialect.value) return
  databaseCredential.value = credential && { id: credential.id, database: credential.publicMeta.database }
}
const dialect = computed(() => {
  switch (props.nodeType?.type) {
    case 'integration.postgres': return 'PostgreSQL'
    case 'integration.mysql': return 'MySQL'
    case 'integration.mariadb': return 'MariaDB'
    case 'integration.mssql': return 'SQL Server'
    case 'integration.oracle': return 'Oracle'
    default: return undefined
  }
})
const clearedColumns = { columns: undefined, filters: undefined, sort: undefined, uniqueSort: undefined, offset: undefined }
const relationParameter = computed(() => {
  const config = props.config
  if (!legacyWrite.value || parameterExpression(config, 'relation') !== undefined) return 'relation'
  if (parameterExpression(config, 'table') !== undefined) return 'table'
  return !stringValue('namespace') && !stringValue('relation')
    && parameterExpression(config, 'namespace') === undefined && typeof config.table === 'string'
    ? 'table' : 'relation'
})

function setCredential(name: string, credential?: Credential) {
  const id = credential?.id
  if (plugin.value && all.value.some(field => field.name === 'binding' && field.options?.some(o => o.credential))) {
    if (id !== stringValue(name)) emit('update:config', { [name]: id })
    return
  }
  if (credential && forgeProviders.some(p => p.type === credential.type)) {
    change({ [name]: id, baseUrl: credential.publicMeta.baseUrl })
    return
  }
  if (database.value && stringValue(name) && stringValue(name) !== id) {
    change({ ...clearedColumns, [name]: id, namespace: undefined, relation: undefined, table: undefined })
  } else {
    set(name, id)
  }
}

const legacyWrite = computed(() => ['insert', 'upsert'].includes(stringValue('operation') ?? ''))
function setRelation(relation: string | undefined, fromPicker: boolean) {
  const useLegacy = !fromPicker && legacyWrite.value && !stringValue('namespace') && typeof props.config.table === 'string'
  change({ ...clearedColumns, table: useLegacy ? relation : undefined, relation: useLegacy ? undefined : relation })
}

// Built-in nodes whose field descriptions are written for the form.
const DESCRIBED = new Set(['core.kvStore', 'core.log', 'core.splitOut', 'integration.smtp', 'integration.rabbitmq', 'trigger.rabbitmq', 'integration.ftp', 'integration.ldap', 'integration.soap', 'integration.oracle', 'trigger.sse', 'trigger.webhook'])
const remoteProtocol = computed(() => props.nodeType?.type === 'integration.sftp' ? 'sftp' : props.nodeType?.type === 'integration.ftp' ? 'ftp' : 'ssh')

// JSON with expressions inside its values. Plain mode would save them as literal text.
const JSON_TEMPLATES: Record<string, string> = {
  'integration.smtp': 'attachments', 'integration.mcpTool': 'arguments', 'integration.grpc': 'message',
  'integration.soap': 'body',
}

function hasValueMode(field: Field) {
  return !!field.runtimeType || (!!field.expression && ['string', 'text', 'code'].includes(field.type))
}

function isSubflowInputSchema(field: Field) {
  return props.nodeType?.type === 'trigger.subflow' && field.name === 'inputSchema'
}

function setBinding(name: string, expression?: string) {
  const next = setParameterExpression(props.config, name, expression)
  if (plugin.value) updatePlugin(next, name)
  else emit('update:config', next)
}

function setMappedPath(name: string, path: string) {
  emit('update:config', { ...setParameterExpression(props.config, name), [name]: path })
}

// Raw JSON view, for anything the form does not cover.
const showJson = ref(false)
const jsonText = ref('')
const jsonError = ref('')
watch(
  [() => props.config, showJson],
  () => {
    if (!jsonError.value) jsonText.value = JSON.stringify(props.config, null, 2)
  },
  { immediate: true },
)
const context = inject(mappingContext, undefined)
const cacheUnit = ref(1)
function changeCacheMode(event: Event) {
  if (!(event.target instanceof HTMLSelectElement)) return
  const select = event.target
  const mode = select.value
  select.value = lookupMode(props.config) ? 'lookup' : 'preserve'
  change({ mode })
}
const cacheSample = inject(expressionInputPage, undefined)
const overwritesField = computed(() => {
  const field = String(props.config.resultField ?? 'result')
  return cacheSample?.value?.items.some(item => item && typeof item === 'object' && Object.hasOwn(item, field))
})
watch(() => props.nodeId, () => {
  const ttl = Number(props.config.ttlSeconds)
  cacheUnit.value = ttl % 3600 === 0 ? 3600 : ttl % 60 === 0 ? 60 : 1
}, { immediate: true })
function setCacheField(event: Event, field: 'ttlSeconds' | 'resultField') {
  if (!(event.target instanceof HTMLInputElement)) return
  set(field, field === 'ttlSeconds' ? event.target.valueAsNumber * cacheUnit.value : event.target.value)
}
const storedDedupScope = computed(() => {
  if (props.nodeType?.type !== 'core.deduplicate') return undefined
  const scope = value('scope')
  return scope === 'acrossRuns' || scope === 'valueChanges' ? scope : undefined
})
const clearingDedup = ref(false)
async function clearDedupData() {
  const flowId = context?.value.flowId
  if (!flowId || props.readonly || clearingDedup.value) return
  clearingDedup.value = true
  try {
    const { liveKeys } = await flowClient.countNodeDedupData({ flowId, nodeId: props.nodeId })
    const flow = context?.value.flowName?.trim() || 'This flow'
    const node = props.nodeName?.trim() || props.nodeId
    const live = BigInt(liveKeys)
    if (!await confirm({
      title: 'Clear Remove Duplicates data?',
      message: `Delete ${live.toLocaleString()} live ${live === 1n ? 'key' : 'keys'} stored across runs for node “${node}” in “${flow}”? This clears all keys and previous values for every state generation and both test and live runs. A run already in progress may process items again. Deleted keys free quota immediately.`,
      confirmLabel: 'Clear data',
      destructive: true,
    })) return
    const { deletedKeys } = await flowClient.clearNodeDedupData({ flowId, nodeId: props.nodeId })
    const deleted = BigInt(deletedKeys)
    toast.success(`Cleared ${deleted.toLocaleString()} stored ${deleted === 1n ? 'key' : 'keys'}.`)
  } catch (error) {
    toast.error(errorMessage(error))
  } finally {
    clearingDedup.value = false
  }
}
const expanded = ref(false)
const editingJson = ref(false)
const buffer = ref('')
const bufferError = ref('')
// The mode belongs to the expanded Code draft. Expressions stay as they are.
const bufferMode = ref('all')
const original = ref('')
const originalMode = ref('')
watch(() => props.codeLine, (line) => { if (line !== undefined) showJson.value = false }, { immediate: true })
watch([() => props.nodeId, () => props.nodeType?.type, () => props.readonly, () => context?.value.flowId], () => {
  expanded.value = false
  jsonError.value = ''
  jsonText.value = JSON.stringify(props.config, null, 2)
}, { flush: 'sync' })
function expand(json: boolean) {
  if (props.readonly) return
  editingJson.value = json
  original.value = json ? jsonText.value : stringValue('source') ?? ''
  buffer.value = original.value
  originalMode.value = codeMode.value
  bufferMode.value = originalMode.value
  bufferError.value = ''
  expanded.value = true
}
function parseJson(text: string): Config {
  const parsed: unknown = JSON.parse(text || '{}')
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) throw new Error('config must be a JSON object')
  return Object.fromEntries(Object.entries(parsed))
}
function focusOpener(event: PointerEvent) {
  if (event.currentTarget instanceof HTMLElement) event.currentTarget.focus()
}
function applyJson(event: FocusEvent) {
  if (props.readonly || expanded.value || (event.relatedTarget instanceof Element && event.relatedTarget.closest('[data-expand-json], [data-toggle-details]'))) return
  try {
    const parsed = parseJson(jsonText.value)
    jsonError.value = ''
    if (JSON.stringify(parsed) !== JSON.stringify(props.config)) emit('update:config', parsed)
  } catch (err) {
    jsonError.value = err instanceof Error ? err.message : String(err)
  }
}
function applyExpanded() {
  if (!expanded.value || props.readonly) return
  try {
    if (editingJson.value) {
      const parsed = parseJson(buffer.value)
      jsonText.value = buffer.value
      jsonError.value = ''
      if (buffer.value !== original.value && JSON.stringify(parsed) !== JSON.stringify(props.config)) emit('update:config', parsed)
    } else {
      const patch: Partial<Config> = {}
      if (buffer.value !== original.value) patch.source = buffer.value
      if (codeMode.value !== 'dynamic' && bufferMode.value !== originalMode.value) patch.mode = bufferMode.value
      if (Object.keys(patch).length) change(patch)
    }
    expanded.value = false
  } catch (err) {
    bufferError.value = err instanceof Error ? err.message : String(err)
  }
}
</script>

<template>
  <div class="config">
    <p
      v-if="nodeType?.description && nodeType.type !== 'core.note'"
      class="description"
    >
      {{ nodeType.description }}
    </p>
    <Alert
      v-if="!nodeType"
      :role="compiling ? 'status' : 'alert'"
    >
      <Info v-if="compiling" />
      <TriangleAlert v-else />
      <AlertDescription>
        {{ compiling ? 'Plugin is compiling in the background. This node will be available shortly.' : 'Unknown or disabled node type.' }}
      </AlertDescription>
    </Alert>
    <StickyNoteEditor
      v-if="!showJson && nodeType?.type === 'core.note'"
      :key="nodeId"
      :config="config"
      :readonly="readonly"
      @change="emit('update:config', $event)"
      @flush="emit('flush-note')"
    />
    <fieldset
      v-else
      :disabled="readonly"
      class="fields"
    >
      <ScreenTextRules
        v-if="screening"
        :key="nodeId"
        :model-value="config.rules"
        :failure="configError"
        :readonly="readonly"
        @update:model-value="set('rules', $event)"
      />
      <MappingEditor
        v-else-if="!showJson && nodeType?.type === 'core.mapFields'"
        :key="nodeId"
        :node-id="nodeId"
        :readonly="readonly"
        :config="config"
        :run-id="runId"
        @apply="change"
      />
      <InternalTableNodeConfig
        v-else-if="!showJson && nodeType?.type === 'core.internal_table'"
        :key="nodeId"
        :behavior-version="nodeType.behaviorVersion"
        :node-id="nodeId"
        :run-id="runId"
        :model-value="config"
        :readonly="readonly"
        @update:model-value="emit('update:config', $event)"
      />
      <div
        v-else-if="!showJson && nodeType?.type === 'core.cache'"
        class="grid gap-3 text-sm"
      >
        <label>Output mode
          <select
            :value="lookupMode(config) ? 'lookup' : 'preserve'"
            class="mt-1 w-full rounded border bg-background p-1"
            :disabled="readonly"
            @change="changeCacheMode"
          >
            <option value="preserve">
              Preserve output
            </option>
            <option value="lookup">
              Enrich each item · HTTP lookup
            </option>
          </select>
        </label>
        <template v-if="lookupMode(config)">
          <p>Use a fixed public HTTPS GET returning one JSON object. Map inputs in Query parameters. Never include secrets.</p>
          <p>Cache inputs: <strong>{{ Array.isArray(config.inputs) && config.inputs.length ? config.inputs.join(', ') : 'Fixed URL' }}</strong></p>
        </template>
        <template v-else>
          <p>Matching input batches reuse the last step’s output. Changing an item or its position starts a new batch.</p>
          <p>A hit skips every step, including writes and messages.</p>
          <p class="text-xs text-muted-foreground">
            Concurrent misses and retries can repeat actions. Only store results safe to share across matching runs.
          </p>
        </template>
        <label>Expires after
          <input
            class="ml-1 w-20 rounded border p-1"
            type="number"
            :min="1"
            :max="86400 / cacheUnit"
            :value="Number(config.ttlSeconds) / cacheUnit"
            :disabled="readonly"
            @change="setCacheField($event, 'ttlSeconds')"
          >
        </label>
        <select
          v-model="cacheUnit"
          aria-label="Expiry unit"
          class="rounded border bg-background p-1"
          :disabled="readonly"
        >
          <option :value="1">
            Seconds
          </option>
          <option :value="60">
            Minutes
          </option>
          <option :value="3600">
            Hours
          </option>
        </select>
        <label v-if="lookupMode(config)">Result field
          <input
            class="w-full rounded border p-1"
            :value="config.resultField ?? 'result'"
            :disabled="readonly"
            @input="setCacheField($event, 'resultField')"
          >
        </label>
        <p
          v-if="lookupMode(config) && overwritesField"
          role="alert"
        >
          This field already exists in the sample and will be overwritten.
        </p>
        <p
          v-if="lookupMode(config)"
          class="text-xs text-muted-foreground"
        >
          Replaces this field on each item.
          The response must allow public caching with max-age, which can shorten the lifetime.
          Cookies, Vary, private responses and results over 16 KiB bypass storage.
        </p>
        <p class="text-xs text-muted-foreground">
          Save and execute the full flow twice to test your own cache. Live triggers use separate entries.
          Results up to 16 KiB can outlive run history. Disabling Cache skips the steps and passes input through.
        </p>
        <Button
          v-if="!readonly && context?.clearCache"
          type="button"
          variant="outline"
          @click="context.clearCache(nodeId)"
        >
          Clear cache
        </Button>
      </div>
      <template v-else-if="!showJson">
        <AgentPreview
          v-if="!readonly && context?.previewDraft && visible.some(f=>f.widget==='agentTools')"
          :key="nodeId"
          :node-id="nodeId"
          :config="config"
          :draft="context.previewDraft"
          :http-credentials="visible.find(f=>f.widget==='agentTools')?.httpCredentials"
          @change="change"
        />
        <ScheduleField
          v-if="scheduleZone"
          :key="nodeId"
          :node-id="nodeId"
          :config="config"
          :zone-field="scheduleZone"
          :failure="configError"
          :readonly="readonly"
          @change="change"
        />
        <Button
          v-if="nodeType?.type === 'core.parseDocument'"
          variant="outline"
          @click="documentOpen = true"
        >
          Source → Data → Output
        </Button>
        <DocumentFlow
          v-if="documentOpen && nodeType?.type === 'core.parseDocument'"
          :config="config"
          :node-id="nodeId"
          :run-id="runId"
          @close="documentOpen = false"
          @apply="change"
        />
        <p
          v-if="visible.length === 0 && !linkRole(nodeType?.type)"
          class="muted"
        >
          This node has no parameters.
        </p>
        <template v-if="nodeType?.type === 'core.variable'">
          <p class="text-xs text-muted-foreground">
            One operation per batch, using the first item. Test runs and live runs have separate values. Tenant values can be read and changed by every workflow. Never store secrets.
          </p>
          <WorkflowVariables
            :key="nodeId"
            picker
            :flow-id="context?.flowId ?? ''"
            :flow-name="context?.flowName"
            :tenant="config.scope === 'tenant'"
            :readonly="readonly"
            @use="(name, scope) => change({ name, scope })"
          />
        </template>
        <p
          v-else-if="nodeType?.type === 'core.stack'"
          class="text-xs text-muted-foreground"
        >
          One operation per batch in this run only. Push uses the first item. Depth reports the size after the operation. Peek and Pop also return found and value. Order operations with edges.
        </p>
        <FormFieldRow
          v-for="field in regularFields"
          :key="field.name"
          v-slot="{ control }"
          class="field"
          :input-id="`${nodeId}-${field.name}`"
          :label="field.type === 'questions' || field.widget === 'decisionUncertain' || field.widget === 'agentLimits' || (graphql && field.name === 'body') || field.type === 'mergeFields' || field.type.startsWith('database') || isSubflowInputSchema(field)
            ? undefined : graphql && field.name === 'baseUrl' ? 'Endpoint' : field.label || field.name"
          :inline="field.type === 'boolean' && !field.runtimeType && field.widget !== 'decisionUncertain'"
          :required="plugin && field.required"
          :description="(plugin || DESCRIBED.has(nodeType?.type ?? '') || field.widget === 'checkbox') && typeof field.description === 'string' ? field.description : undefined"
          :error="fieldError(field)"
          @leave="touched.add(field.name)"
        >
          <ApprovalEditor
            v-if="nodeType?.type === 'core.approval' && field.name === 'review'"
            :key="nodeId"
            :node-id="nodeId"
            :run-id="runId"
            :readonly="readonly"
            :value="value(field.name)"
            @change="set(field.name, $event)"
          />
          <QuestionsField
            v-else-if="field.type === 'questions' || field.widget === 'decisionUncertain'"
            :key="nodeId"
            :routing="field.widget === 'decisionUncertain'"
            :single="nodeType?.type === 'ai.yesNo'"
            :node-id="nodeId"
            :run-id="runId"
            :config="config"
            :readonly="readonly"
            @change="change"
          />
          <AgentLibrary
            v-else-if="field.widget === 'agentTools' || field.widget === 'agentSkills'"
            :key="`${nodeId}:${field.name}`"
            :node-id="nodeId"
            :config="config"
            :readonly="readonly"
            :http-credentials="field.httpCredentials"
            :field="field.widget === 'agentTools' ? 'tools' : 'skills'"
            @change="set(field.name, $event)"
          />
          <GrpcDefinitionField
            v-else-if="field.widget === 'grpcDefinition'"
            :key="`${nodeId}:${field.name}`"
            :input-id="`${nodeId}-${field.name}`"
            :endpoint="stringValue('endpoint') ?? ''"
            :credential="stringValue('credential') || undefined"
            :schema="stringValue('schema') ?? ''"
            :method="stringValue('method') ?? ''"
            :message="config.message"
            :readonly="readonly"
            @change="change"
          />
          <McpToolField
            v-else-if="field.widget === 'mcpTool'"
            :key="`${nodeId}:${field.name}`"
            :input-id="`${nodeId}-${field.name}`"
            :credential="stringValue('credential')"
            :tool="config[field.name]"
            :arguments="config.arguments"
            :readonly="readonly"
            @change="change"
          />
          <AgentResult
            v-else-if="field.widget === 'agentResult' || field.widget === 'extractResult'"
            :key="nodeId"
            :node-id="nodeId"
            :agent="field.widget === 'agentResult'"
            :config="config"
            :readonly="readonly"
            @change="change"
          />
          <AgentLimits
            v-else-if="field.widget === 'agentLimits'"
            :config="config"
            :readonly="readonly"
            @change="change"
          />
          <GraphqlField
            v-else-if="graphql && field.name === 'body'"
            :key="`${nodeId}:${credentialRevision}`"
            :endpoint="stringValue('baseUrl') || ''"
            :node-id="nodeId"
            :run-id="runId"
            :credential="stringValue('credential')"
            :parameters="config.query"
            :model-value="stringValue('body') ?? '{}'"
            @update:model-value="set('body', $event)"
          />
          <MergeFields
            v-else-if="field.type === 'mergeFields'"
            :count="inputPorts(nodeType, config).length"
            :model-value="value(field.name)"
            @update:model-value="set(field.name, $event)"
          />
          <CredentialPicker
            v-else-if="field.type === 'credential'"
            ref="pickers"
            :control="control"
            :needs-approval="needsApproval"
            :input-id="`${nodeId}-${field.name}`"
            :types="nodeType?.credentials.find((entry) => entry.field === field.name)?.types ?? []"
            :empty-label="nodeType?.type === 'integration.ssh' && field.name === 'jumpCredential' ? 'Direct connection' : undefined"
            :anonymous="graphql || nodeType?.type === 'integration.soap' || nodeType?.type === 'trigger.sse' || (plugin && !field.required)"
            :disabled="readonly"
            :model-value="stringValue(field.name)"
            :base-url="stringValue('baseUrl')"
            @picked="setCredential(field.name, $event)"
            @resolved="resolveDatabase(field.name, $event)"
            @edited="editedCredential"
          />
          <SubflowField
            v-else-if="field.type === 'subflow'"
            :input-id="`${nodeId}-${field.name}`"
            :node-id="nodeId"
            :run-id="runId"
            :flow-id="stringValue(field.name)"
            :mapping="config.mapping"
            :hide-mapping="config.mode === 'batches'"
            :readonly="readonly"
            @update:flow-id="emit('update:config', { ...config, [field.name]: $event, mapping: [] })"
            @update:mapping="set('mapping', $event)"
          />
          <SubflowInputSchemaField
            v-else-if="isSubflowInputSchema(field)"
            :key="nodeId"
            :input-id="`${nodeId}-${field.name}`"
            :readonly="readonly"
            :model-value="config[field.name]"
            @update:model-value="set(field.name, $event)"
          />
          <PackageEntryField
            v-else-if="field.type === 'packageEntry'"
            :input-id="`${nodeId}-${field.name}`"
            :node-id="nodeId"
            :run-id="runId"
            :target="value(field.name)"
            :mapping="config.mapping"
            :readonly="readonly"
            @update:target="set(field.name, $event)"
            @update:mapping="set('mapping', $event)"
          />
          <AiModelField
            v-else-if="field.type === 'aiModel' && !field.runtimeType"
            :input-id="`${nodeId}-${field.name}`"
            :credential="stringValue('credential')"
            :purpose="field.purpose === 'decision' ? ModelListPurpose.DECISION : nodeType?.type === 'ai.embed' ? ModelListPurpose.EMBEDDING : ModelListPurpose.CHAT"
            :model-value="stringValue(field.name)"
            :readonly="readonly"
            @update:model-value="set(field.name, $event)"
          />
          <template v-else-if="field.type === 'databaseTarget'">
            <label :for="`${nodeId}-database-namespace`">{{ field.namespaceLabel }}</label>
            <ExpressionModeField
              :input-id="`${nodeId}-database-namespace`"
              :label="field.namespaceLabel ?? 'Schema'"
              :node-id="nodeId"
              :run-id="runId"
              runtime-type="string"
              :model-value="stringValue('namespace')"
              :binding="parameterExpression(config, 'namespace')"
              :readonly="readonly"
              @update:binding="setBinding('namespace', $event)"
            >
              <DatabaseCatalogPicker
                :input-id="`${nodeId}-database-namespace`"
                :label="field.namespaceLabel ?? 'Schema'"
                :model-value="stringValue('namespace')"
                :credential="stringValue('credential')"
                :readonly="readonly"
                @update:model-value="change({ ...clearedColumns, namespace: $event, relation: undefined, table: undefined })"
              />
            </ExpressionModeField>
            <label :for="`${nodeId}-database-relation`">Table or view</label>
            <ExpressionModeField
              :input-id="`${nodeId}-database-relation`"
              label="Table or view"
              :node-id="nodeId"
              :run-id="runId"
              runtime-type="string"
              :model-value="stringValue('relation') ?? stringValue('table')"
              :binding="parameterExpression(config, relationParameter)"
              :readonly="readonly"
              @update:binding="setBinding(relationParameter, $event)"
            >
              <DatabaseCatalogPicker
                :input-id="`${nodeId}-database-relation`"
                label="Table or view"
                :model-value="stringValue('relation') ?? stringValue('table')"
                :credential="stringValue('namespace') ? stringValue('credential') : undefined"
                :namespace="stringValue('namespace')"
                :readonly="readonly"
                @update:model-value="setRelation($event, !!stringValue('namespace'))"
              />
            </ExpressionModeField>
          </template>
          <DatabaseArguments
            v-else-if="field.type === 'databaseArguments'"
            :value="config.arguments"
            :output-modes="(dialect === 'PostgreSQL' || dialect === 'Oracle') && config.operation === 'procedure'"
            :readonly="readonly"
            @change="set('arguments', $event)"
          />
          <DatabaseWriteField
            v-else-if="field.type === 'databaseWrite'"
            :key="nodeId"
            :node-id="nodeId"
            :driver="nodeType?.type"
            :run-id="runId"
            :readonly="readonly"
            :config="config"
            @change="emit('update:config', $event)"
          />
          <DatabaseSelectField
            v-else-if="field.type === 'databaseSelect'"
            :node-id="nodeId"
            :run-id="runId"
            :readonly="readonly"
            :config="config"
            :credential="stringValue('credential')"
            :namespace="stringValue('namespace')"
            :relation="stringValue('relation')"
            @binding="setBinding"
            @change="change"
          />
          <SqlField
            v-else-if="dialect && field.name === 'sql' && field.type === 'code'"
            :key="JSON.stringify([context?.flowId, nodeId, dialect, stringValue('operation'), readonly])"
            :node-id="nodeId"
            :input-id="`${nodeId}-${field.name}`"
            :label="field.label"
            :required="field.required"
            :example="field.placeholder"
            :dialect="dialect"
            :credential="stringValue('credential')"
            :namespace="parameterExpression(config, 'namespace') === undefined ? stringValue('namespace') : undefined"
            :connection-database="databaseCredential?.id === stringValue('credential') ? databaseCredential?.database : undefined"
            :readonly="readonly"
            :model-value="stringValue('sql') ?? ''"
            @update:model-value="set('sql', $event)"
          />
          <template v-else-if="nodeType?.type === 'core.code' && field.name === 'source'">
            <JavascriptField
              :key="`${nodeId}-${readonly}`"
              :node-id="nodeId"
              :mode="codeMode"
              :input-id="`${nodeId}-${field.name}`"
              :readonly="readonly"
              :line="codeLine"
              :error="codeError"
              :model-value="stringValue(field.name) || ''"
              @update:model-value="set(field.name, $event)"
              @switch-mode="set('mode', $event)"
              @line-shown="emit('code-line-shown')"
            />
            <Button
              v-if="!readonly"
              size="sm"
              variant="outline"
              class="self-end"
              @click="expand(false)"
            >
              <Maximize2 /> Expand editor
            </Button>
          </template>
          <ExpressionModeField
            v-else-if="hasValueMode(field) && (!readonly || field.runtimeType)"
            :key="`${nodeId}-${field.name}`"
            :control="control"
            :node-id="nodeId"
            :run-id="runId"
            :input-id="`${nodeId}-${field.name}`"
            :label="field.label"
            :model-value="value(field.name)"
            :prefer-expression="(!!dialect && field.name === 'parameters') || (!!nodeType && JSON_TEMPLATES[nodeType.type] === field.name)"
            :preview-issue="isKv && field.name === 'value' ? result => kvPreviewIssue(kvKind, result) : undefined"
            :runtime-type="field.runtimeType"
            :map-path="mappedPath(field, config, all)"
            :binding="parameterExpression(config, field.name)"
            :readonly="readonly"
            @update:model-value="set(field.name, $event)"
            @update:binding="setBinding(field.name, $event)"
            @map-path="setMappedPath(field.name, $event)"
          >
            <template #default="{ value: plainValue, update }">
              <KvValueInput
                v-if="isKv && field.name === 'value'"
                :input-id="`${nodeId}-value`"
                :type="kvKind"
                :model-value="plainValue"
                :readonly="readonly"
                @update:model-value="update"
              />
              <div
                v-else-if="nodeType?.type === 'core.approval' && field.name === 'timeoutSeconds'"
                class="space-y-2"
              >
                <select
                  aria-label="Timeout preset"
                  class="w-full rounded border bg-background p-2"
                  :disabled="readonly"
                  :value="[3600,86400,259200,604800].includes(Number(plainValue)) ? plainValue : ''"
                  @change="changeTimeout($event, update)"
                >
                  <option value="3600">
                    One hour
                  </option>
                  <option value="86400">
                    One day
                  </option>
                  <option value="259200">
                    Three days
                  </option>
                  <option value="604800">
                    Seven days
                  </option>
                  <option value="">
                    Custom seconds
                  </option>
                </select>
                <input
                  :id="`${nodeId}-${field.name}`"
                  class="w-full rounded border p-2"
                  :disabled="readonly"
                  type="number"
                  min="1"
                  max="2592000"
                  :value="plainValue"
                  @input="changeTimeout($event, update)"
                >
              </div>
              <AiModelField
                v-else-if="field.type === 'aiModel'"
                :input-id="`${nodeId}-${field.name}`"
                :credential="stringValue('credential')"
                :purpose="nodeType?.type === 'ai.embed' ? ModelListPurpose.EMBEDDING : ModelListPurpose.CHAT"
                :model-value="typeof plainValue === 'string' ? plainValue : undefined"
                :readonly="readonly"
                @update:model-value="update"
              />
              <RemotePathField
                v-else-if="(nodeType?.type === 'integration.ssh' && ['workingDirectory', 'targetDirectory', 'path'].includes(field.name))
                  || (nodeType?.type === 'integration.sftp' && field.name === 'path')
                  || (nodeType?.type === 'integration.ftp' && ['path', 'newPath'].includes(field.name))"
                :file="field.name === 'newPath' || (field.name === 'path' && !(nodeType.type === 'integration.ftp' && config.operation === 'list'))"
                :protocol="remoteProtocol"
                :label="field.label"
                :input-id="`${nodeId}-${field.name}`"
                :credential="stringValue('credential')"
                :jump="stringValue('jumpCredential')"
                :operation="stringValue('operation')"
                :destination="field.name === 'newPath' || stringValue('operation') === 'upload'"
                :model-value="typeof plainValue === 'string' ? plainValue : ''"
                :readonly="readonly"
                @update:model-value="update"
              />
              <FieldInput
                v-else
                :template-key-values="nodeType?.type === 'core.http' && field.templateKeyValues && ['query', 'headers'].includes(field.name)"
                :control="control"
                :inherit-timezone="nodeType?.type === 'core.dateTime'"
                :field="field"
                :node-id="nodeId"
                :run-id="runId"
                :input-id="`${nodeId}-${field.name}`"
                :model-value="plainValue"
                :readonly="readonly"
                @update:model-value="update"
              />
            </template>
          </ExpressionModeField>
          <template v-else-if="loopV2 && field.name === 'nextInput'">
            <JsonTextarea
              :id="`${nodeId}-nextInput`"
              :model-value="mappingText"
              placeholder="{&quot;jobId&quot;:&quot;{{ $run.input.jobId }}&quot;}"
              @update:model-value="updateMapping"
            />
            <small
              v-if="config.nextInput != null && (typeof config.nextInput !== 'object' || Array.isArray(config.nextInput))"
              class="error"
            >
              Enter a JSON object or leave this blank.
            </small>
          </template>
          <PluginChoices
            v-else-if="plugin && nodeType && field.type === 'keyValue' && field.widget === 'columnMapping' && field.lookup === 'declared'"
            :key="`${nodeId}:${field.name}`"
            :flow-id="context?.flowId ?? ''"
            :kind="nodeType.type"
            :field="field"
            :config="config"
            :visible-fields="visible"
            :revision="credentialRevision"
          >
            <template #columns="lookup">
              <PluginColumnMapping
                v-bind="lookup"
                :input-id="`${nodeId}-${field.name}`"
                :node-id="nodeId"
                :run-id="runId"
                :readonly="readonly"
                :match="!!field.matchOperation && config.operation === field.matchOperation"
                :model-value="value(field.name)"
                @update:model-value="set(field.name, $event)"
              >
                <Button
                  v-if="lookupPicker"
                  type="button"
                  size="sm"
                  variant="outline"
                  @click="lookupPicker.openEdit()"
                >
                  Edit credential
                </Button>
              </PluginColumnMapping>
            </template>
          </PluginChoices>
          <FieldInput
            v-else
            :template-key-values="plugin && field.expression && field.templateKeyValues"
            :control="control"
            :inherit-timezone="nodeType?.type === 'core.dateTime'"
            :field="field"
            :node-id="nodeId"
            :run-id="runId"
            :readonly="readonly"
            :input-id="`${nodeId}-${field.name}`"
            :model-value="value(field.name)"
            @update:model-value="set(field.name, $event)"
          />
          <KvKeyPicker
            v-if="isKv && field.name === 'key' && !readonly"
            :key="nodeId"
            @pick="pickKey"
          />
          <p
            v-if="isKv && field.name === 'operation' && (config.operation === 'set' || config.operation === 'delete')"
            class="text-xs text-muted-foreground"
          >
            Manual and triggered runs share these keys. A test run can change or delete a value used by a live flow.
            Try a separate key such as <code>sandbox.orders.pageSize</code>.
          </p>
          <p
            v-if="isKv && field.name === 'valueType' && kvKind === 'null'"
            class="text-xs text-muted-foreground"
          >
            Null keeps the key present with no value. Use Delete to remove it.
          </p>
          <p
            v-if="nodeType?.type === 'core.approval' && field.name === 'timeoutSeconds'"
            class="muted"
          >
            An earlier run deadline can shorten this wait and stop the run.
          </p>
          <p
            v-if="scheduleZone && field.name === 'missed'"
            class="muted"
          >
            After downtime, Catch up once runs once for missed occurrences. Skip waits for the next one.
          </p>
          <div
            v-if="nodeType?.type === 'core.http' && field.name === 'batchPauseMs' && batchPreview"
            class="space-y-1 text-xs text-muted-foreground"
          >
            <p>Up to {{ batchPreview.concurrent }} in flight. One request per item, in input order on output.</p>
            <p v-if="batchPreview.batches !== undefined">
              {{ batchPreview.batches }} batches · {{ batchPreview.pauses }} breaks · {{ batchPreview.seconds }} s added
            </p>
            <p :class="{ 'text-destructive': batchPreview.seconds > 30 }">
              Maximum 30 s of pauses. For longer delays use Loop over items with Wait.
            </p>
            <p v-if="config.batching === 'parallel'">
              Use sequential mode for binary transfers and pagination. Retries may repeat requests already sent.
            </p>
          </div>
          <div
            v-if="loopV2 && field.name === 'mode' && ['pagination', 'condition'].includes(String(config.mode))"
            class="rounded-md bg-muted p-3 text-xs"
          >
            Use one seed item. Iterations run sequentially and stop on failure.
            <template v-if="config.mode === 'pagination'">
              <template v-if="!source">
                Place Select Rows first and enable Paginate results, or configure an HTTP query parameter or GraphQL variable.
              </template>
              <template v-else>
                Continue while the condition is true on the selected output. The next value changes only the next request.
              </template>
            </template>
            <template v-else>
              While checks each input before dispatch. Until checks the last step after each iteration. Leave Next input blank to reuse the result.
            </template>
          </div>
          <div
            v-if="nodeType?.type === 'core.loop' && field.name === 'output' && (!loopV2 || (config.mode ?? 'forEach') === 'forEach')"
            class="space-y-1 rounded-md bg-muted p-3 text-xs"
          >
            <p v-if="inputCount !== undefined && Number(value('batchSize')) > 0">
              {{ inputCount }} items → {{ Math.ceil(inputCount / Number(value('batchSize'))) }} batches
            </p>
            <p>Process up to {{ Number(value('batchSize')) * (value('execution') === 'parallel' ? Number(value('concurrency')) : 1) }} items per wave. The next wave waits for all its predecessors.</p>
            <p>Done returns {{ value('output') === 'summary' ? 'one summary with item and batch counts' : 'the final step’s rows in batch order' }}.</p>
          </div>
          <div
            v-if="field.type === 'subflow' && config.mode === 'batches' && !stringValue(field.name)"
            class="space-y-2 text-xs"
          >
            <p>Select a saved flow with a Sub-flow trigger, or put the steps directly on this canvas.</p>
            <Button
              v-if="!readonly"
              size="sm"
              variant="outline"
              @click="emit('use-inline-loop')"
            >
              Use inline loop instead
            </Button>
          </div>
          <PluginChoices
            v-if="!readonly && nodeType && /^(tenantpkg|devlink)\./.test(nodeType.type) && field.type === 'string' && field.lookup"
            :key="`${nodeId}:${field.name}`"
            :flow-id="context?.flowId ?? ''"
            :kind="nodeType.type"
            :field="field"
            :config="config"
            :visible-fields="visible"
            :revision="credentialRevision"
            @pick="updatePlugin({ ...config, [field.name]: $event }, field.name, true)"
          >
            <template #credential-error>
              <Button
                v-if="lookupPicker"
                type="button"
                size="sm"
                variant="outline"
                @click="lookupPicker.openEdit()"
              >
                Edit credential
              </Button>
            </template>
          </PluginChoices>
          <p
            v-if="nodeType?.type === 'core.executeFlow' && field.name === 'mode' && config.mode === 'perItem'"
            class="text-xs text-muted-foreground"
          >
            All child runs are queued together. Available workers determine parallelism. Keep Wait for completion on to return outputs in input order.
          </p>
          <p
            v-if="nodeType?.type === 'core.executeFlow' && field.name === 'collectResults'"
            class="text-xs text-muted-foreground"
          >
            Batches run one at a time. Done returns one summary with counts and, if enabled, a results array.
            For concurrent requests, set HTTP Request to Parallel in the sub-flow.
          </p>
          <p
            v-if="isMerge && field.name === 'branch' && !parameterExpression(config, field.name) && !field.options?.some((option) => option.value === value(field.name))"
            class="text-xs text-destructive"
          >
            Choose one of the configured inputs.
          </p>
          <div
            v-if="field.name === 'sessionKey' && canSetChatMemory"
            class="grid justify-items-start gap-1"
          >
            <Button
              type="button"
              size="sm"
              variant="outline"
              @click="set('sessionKey', conversationSessionKey)"
            >
              Remember this conversation
            </Button>
            <p class="text-xs text-muted-foreground">
              Stores the agent’s last ten exchanges separately for each Workflow Chat conversation.
            </p>
          </div>
          <div
            v-if="database && dialect !== 'SQL Server' && dialect !== 'Oracle' && field.name === 'sql' && props.config.sqlVersion !== 1 && !readonly"
            class="grid justify-items-start gap-1"
          >
            <p class="text-xs text-muted-foreground">
              This node uses legacy SQL execution. Turning on direct SQL can change how some column types are returned.
            </p>
            <Button
              type="button"
              size="sm"
              variant="outline"
              @click="change({ sqlVersion: 1, sqlMode: 'each' })"
            >
              Enable direct SQL
            </Button>
          </div>
          <ExpressionButton
            v-if="!readonly && field.expression && field.type !== 'keyValue' && !hasValueMode(field)"
            class="self-end"
            :value="stringValue(field.name)"
            :node-id="nodeId"
            :run-id="runId"
            @apply="set(field.name, $event)"
          />
        </FormFieldRow>
        <PluginOptions
          v-if="optionFields.length"
          :fields="optionFields"
          :config="config"
          :node-id="nodeId"
          :readonly="readonly"
          @change="updatePlugin"
        />
        <LogPreview
          v-if="!readonly && nodeType?.type === 'core.log' && nodeType.behaviorVersion === 3"
          :config="config"
          :node-id="nodeId"
        />
        <div
          v-if="storedDedupScope && !readonly"
          class="grid justify-items-start gap-1"
        >
          <p class="text-xs text-muted-foreground">
            <template v-if="storedDedupScope === 'valueChanges'">
              Compares each item with the previous value, including across runs. The first value sets the baseline unless you forward it.
            </template>
            <template v-else-if="value('ttlSeconds') === 0">
              Each distinct key uses quota until cleared. Returning to a previous value is a duplicate.
            </template>
            <template v-else>
              Expiry starts when a key first passes. Repeated items do not extend it.
            </template>
          </p>
          <Button
            type="button"
            size="sm"
            variant="outline"
            :disabled="clearingDedup"
            @click="clearDedupData"
          >
            Clear data
          </Button>
          <p class="text-xs text-muted-foreground">
            Deletes keys and previous values across every state generation and both test and live runs.
          </p>
        </div>
      </template>
      <template v-else>
        <JsonTextarea
          v-model="jsonText"
          class="h-72"
          aria-label="Node configuration JSON"
          :aria-invalid="!!jsonError"
          @blur="applyJson"
        />
        <Button
          v-if="!readonly"
          data-expand-json
          size="sm"
          variant="outline"
          class="self-end"
          @pointerdown.prevent="focusOpener"
          @click="expand(true)"
        >
          <Maximize2 /> Expand editor
        </Button>
        <small
          v-if="jsonError"
          class="error"
        >{{ jsonError }}</small>
      </template>
    </fieldset>
    <NodeEditorDialog
      v-if="!readonly"
      v-model:open="expanded"
      :title="editingJson ? 'Node configuration JSON' : 'JavaScript'"
      description="Apply changes to this node in the draft."
    >
      <template
        v-if="!editingJson"
        #toolbar
      >
        <span
          v-if="codeMode === 'dynamic'"
          class="text-sm text-muted-foreground"
        >Mode from expression: <code>{{ parameterExpression(config, 'mode') }}</code></span>
        <SegmentedControl
          v-else
          v-model="bufferMode"
          :options="codeModes"
          aria-label="Mode"
        />
      </template>
      <JsonTextarea
        v-if="editingJson"
        v-model="buffer"
        class="min-h-0 flex-1"
        aria-label="Expanded node configuration JSON"
        :aria-invalid="!!bufferError"
      />
      <JavascriptField
        v-else
        v-model="buffer"
        :node-id="nodeId"
        :mode="codeMode === 'dynamic' ? codeMode : bufferMode === 'each' ? 'each' : 'all'"
        expanded
        :error="buffer === original && bufferMode === originalMode ? codeError : undefined"
        :input-id="`${nodeId}-expanded-source`"
        @switch-mode="bufferMode = $event"
      />
      <p
        v-if="bufferError"
        role="alert"
        class="max-h-24 overflow-auto p-2 text-sm text-destructive wrap-anywhere"
      >
        {{ bufferError }}
      </p>
      <template #actions>
        <Button
          variant="outline"
          @click="expanded = false"
        >
          Cancel
        </Button>
        <Button @click="applyExpanded">
          Apply
        </Button>
      </template>
    </NodeEditorDialog>
    <button
      v-if="!screening"
      type="button"
      class="link"
      @click="showJson = !showJson"
    >
      {{ showJson ? 'Back to form' : 'Edit as JSON' }}
    </button>
    <p
      v-if="!screening && nodeType?.type !== 'core.note' && nodeType?.type !== 'core.code'"
      class="hint"
    >
      Use Expression mode to enter values such as <code v-pre>{{ $json.field }}</code>, <code v-pre>{{ $run.input }}</code>
      or <code v-pre>{{ $itemIndex }}</code>.
    </p>
  </div>
</template>

<style scoped>
.config {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.fields {
  display: flex;
  flex-direction: column;
  gap: 0.9rem;
  border: 0;
  padding: 0;
  margin: 0;
  min-width: 0;
}
label {
  font-size: 0.85rem;
  font-weight: 600;
}
.description,
.muted,
.hint {
  margin: 0;
  font-size: 0.85rem;
  color: var(--muted-foreground);
}
.json {
  font-family: ui-monospace, monospace;
  font-size: 0.8rem;
}
.error {
  color: var(--destructive);
}
.link {
  align-self: flex-start;
  border: 0;
  background: none;
  padding: 0;
  color: var(--primary);
  cursor: pointer;
  font-size: 0.85rem;
}
</style>
