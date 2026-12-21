<script setup lang="ts">
import { ArrowRight } from '@lucide/vue'
import { computed, inject, onMounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'

import { errorMessage, flowClient, packageClient } from '@/api/client'
import SimpleSelect, { type Option } from '@/components/SimpleSelect.vue'

import { flowBreadcrumbTrail, flowEditorLocation } from '../breadcrumbs'
import { flowPackage } from '../packageContext'
import SubflowItemMapping from './SubflowItemMapping.vue'

type Mapping = { name: string; value: string }

const props = defineProps<{
  inputId: string
  nodeId: string
  runId?: string
  flowId?: string
  mapping?: unknown
  hideMapping?: boolean
  readonly?: boolean
}>()
const emit = defineEmits<{ 'update:flowId': [string]; 'update:mapping': [Mapping[]] }>()
const parentPackage = inject(flowPackage, undefined)
const route = useRoute()
const choices = ref<Option[]>()
const availableId = ref<string>()
const target = computed(() => {
  const currentId = route.params.id
  const id = availableId.value
  if (route.name !== 'flow' || typeof currentId !== 'string' || !id || id !== props.flowId || id.toLowerCase() === currentId.toLowerCase()) return
  return flowEditorLocation(id, [...flowBreadcrumbTrail(route.query.via, currentId), currentId])
})
const schema = ref<unknown>()
const description = ref('')
const error = ref('')
const choicesError = ref('')

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function decode(text: string): unknown {
  return JSON.parse(text || '{}')
}

const options = computed(() => {
  // Reka caches the label when an option mounts. Only add the fallback after lookup.
  if (!choices.value) return []
  if (props.flowId && !choices.value.some((entry) => entry.value === props.flowId)) {
    return [...choices.value, { value: props.flowId, label: 'Unavailable sub-flow' }]
  }
  return choices.value
})
const placeholder = computed(() => {
  if (choicesError.value) return 'Could not load sub-flows'
  if (!choices.value) return 'Loading sub-flows…'
  return parentPackage?.value ? 'Select a package member' : 'Select a saved sub-flow'
})

onMounted(async () => {
  try {
    if (parentPackage?.value) {
      const { draft } = await packageClient.getPackageDraft({ packageName: parentPackage.value })
      choices.value = (draft?.members ?? []).map((flow) => ({ value: flow.id, label: flow.name }))
    } else {
      const { flows } = await flowClient.listFlows({})
      choices.value = flows.filter((flow) => flow.hasSubflowTrigger).map((flow) => ({ value: flow.id, label: flow.name }))
    }
  } catch (failure) {
    choicesError.value = errorMessage(failure)
  }
})

watch(() => props.flowId, async (id, _, invalidate) => {
  const controller = new AbortController()
  invalidate(() => controller.abort())
  availableId.value = undefined
  schema.value = undefined
  description.value = ''
  error.value = ''
  if (!id) return
  try {
    const { flow } = await flowClient.getFlow({ id }, { signal: controller.signal })
    if (controller.signal.aborted) return
    if (flow) availableId.value = id
    const trigger = flow?.nodes.find((node) => node.type === 'trigger.subflow')
    if (!trigger) throw new Error('The saved flow does not have a Sub-flow trigger.')
    const config = decode(trigger.configJson)
    if (!record(config)) return
    description.value = typeof config.description === 'string' ? config.description : ''
    schema.value = typeof config.inputSchema === 'string' ? decode(config.inputSchema) : config.inputSchema
  } catch (failure) {
    if (!controller.signal.aborted) error.value = errorMessage(failure)
  }
}, { immediate: true })

function select(id: string | undefined) {
  if (!id || id === props.flowId) return
  emit('update:flowId', id)
}
</script>

<template>
  <SimpleSelect
    :id="inputId"
    :model-value="flowId"
    :options="options"
    :disabled="readonly || !choices"
    :placeholder="placeholder"
    @update:model-value="select"
  />
  <RouterLink
    v-if="target"
    :to="target"
    class="inline-flex w-fit items-center gap-1 rounded-sm text-sm text-primary-text hover:underline focus-visible:outline-2 focus-visible:outline-ring"
  >
    Open sub-flow
    <ArrowRight
      aria-hidden="true"
      class="size-3.5"
    />
  </RouterLink>
  <p
    v-if="error || (!readonly && choicesError)"
    class="text-xs text-destructive"
  >
    {{ error || choicesError }}
  </p>
  <p
    v-if="description"
    class="text-xs text-muted-foreground"
  >
    {{ description }}
  </p>
  <SubflowItemMapping
    v-if="flowId && !hideMapping"
    :input-id="inputId"
    :node-id="nodeId"
    :run-id="runId"
    :schema="schema"
    :mapping="mapping"
    :readonly="readonly"
    @update:mapping="emit('update:mapping', $event)"
  />
</template>
