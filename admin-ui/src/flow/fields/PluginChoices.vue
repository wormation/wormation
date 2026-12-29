<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { errorMessage, pluginClient } from '@/api/client'
import type { LookupPluginChoicesResponse, PluginChoice } from '@/gen/wormation/v1/plugin_pb'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { parameterExpression, type Config, type Field } from '../schema'

const props = defineProps<{
  flowId: string
  kind: string
  field: Field
  config: Config
  visibleFields: Field[]
  revision: number
}>()
const emit = defineEmits<{ pick: [value: string] }>()
type State = { status: 'closed' | 'loading' | 'editing' }
  | { status: 'error'; message: string }
  | { status: 'ready'; page: LookupPluginChoicesResponse }
const state = ref<State>({ status: 'closed' })
const review = ref(false)
const columnContext = ref(0)
const selected = ref<Pick<PluginChoice, 'label' | 'value'>>()
const search = ref('')
const publicHost = computed(() => props.field.lookup === 'declared' ? props.field.lookupPublicHost : undefined)
const credential = computed(() => !publicHost.value && typeof props.config.credential === 'string' ? props.config.credential : '')
const parents = computed(() => {
  const legacy = props.field.lookupParent
  const variants = props.field.lookupVariants
  const variant = variants?.find(v => Object.entries(v.when).every(([name, choices]) => {
    const field = props.visibleFields.find(f => f.name === name)
    const value = props.config[name] ?? field?.default
    return field && typeof value === 'string' && choices.includes(value)
  }))
  if (variants && !variant) return { values: {}, reason: 'Enter a value manually for this operation.' }
  const declarations = props.field.lookup === 'declared' ? variant?.parents ?? props.field.lookupParents ?? []
    : legacy ? [{ name: legacy, label: legacy, optional: false }] : []
  const values: Record<string, string> = {}
  for (const { name, label, optional } of declarations) {
    const field = props.visibleFields.find(f => f.name === name)
    if (!field && optional) continue
    const value = props.config[name] ?? field?.default
    if (parameterExpression(props.config, name) !== undefined
      || (typeof value === 'string' && (value.includes('{{') || ['.', '..'].includes(value.trim())))) {
      return { values, reason: `Enter a literal value for ${label} first.` }
    }
    if (!field || typeof value !== 'string' || !value.trim()) {
      if (optional) continue
      return { values, reason: `Choose ${field?.label ?? label} first.` }
    }
    values[name] = value
  }
  return { values, reason: '' }
})
const reason = computed(() => {
  if (!props.flowId) return 'Save this flow before looking up values.'
  if (!credential.value && !publicHost.value) return 'Select a saved connection or enter a value manually.'
  if (parents.value.reason) return parents.value.reason
  if (parameterExpression(props.config, props.field.name) !== undefined) return 'Switch to a fixed value to choose from the service.'
  return ''
})
let controller: AbortController | undefined
let timer: ReturnType<typeof setTimeout> | undefined
function cancel() {
  clearTimeout(timer)
  controller?.abort()
}
function close() {
  cancel()
  state.value = { status: 'closed' }
  search.value = ''
}
onBeforeUnmount(cancel)
watch([credential, publicHost, () => JSON.stringify(parents.value), reason, () => props.revision, () => props.flowId, () => props.kind], () => {
  close()
  columnContext.value++
  selected.value = undefined
  review.value = !!props.config[props.field.name]
}, { flush: 'sync' })
watch(() => props.config[props.field.name], value => {
  if (selected.value?.value !== value) selected.value = undefined
  review.value = false
})

async function load(continuation = '') {
  cancel()
  if (reason.value) return
  const request = new AbortController()
  controller = request
  state.value = { status: 'loading' }
  try {
    const page = await pluginClient.lookupPluginChoices({
      flowId: props.flowId, kind: props.kind, field: props.field.name, credentialId: credential.value,
      parents: parents.value.values,
      search: search.value, continuation,
    }, { signal: request.signal })
    if (!request.signal.aborted) state.value = { status: 'ready', page }
  } catch (error) {
    if (!request.signal.aborted) state.value = { status: 'error', message: errorMessage(error) }
  }
}
function filter(text: string | number) {
  cancel()
  search.value = String(text)
  if (publicHost.value) {
    state.value = { status: 'editing' }
    return
  }
  state.value = { status: 'loading' }
  timer = setTimeout(() => { void load() }, 350)
}
function pick({ label, value }: PluginChoice) {
  close()
  selected.value = { label, value }
  review.value = false
  emit('pick', value)
}
</script>

<template>
  <slot
    v-if="$slots.columns"
    :key="columnContext"
    name="columns"
    :load="() => load()"
    :reason="reason"
    :review="review"
    :loading="state.status === 'loading'"
    :error="state.status === 'error' ? state.message : undefined"
    :page="state.status === 'ready' ? state.page : undefined"
  />
  <div
    v-else
    class="grid gap-1 text-xs"
    @keydown.esc.stop="close"
  >
    <p
      v-if="publicHost"
      class="text-muted-foreground"
    >
      Public lookup on {{ publicHost }}. Wormation filters the results without sending your search text to this host.
    </p>
    <p
      v-if="selected && selected.label !== selected.value"
      class="break-all"
      role="status"
    >
      {{ selected.label }}
    </p>
    <p
      v-if="review"
      role="status"
    >
      Check this value against the new selection.
    </p>
    <p
      v-if="reason"
      class="text-muted-foreground"
    >
      {{ reason }}
    </p>
    <Button
      v-else-if="state.status === 'closed'"
      type="button"
      size="sm"
      variant="outline"
      @click="load()"
    >
      Look up {{ field.label }}
    </Button>
    <template v-else>
      <div class="flex items-center gap-1">
        <Input
          :aria-label="`Search ${field.label}`"
          :model-value="search"
          placeholder="Search"
          @update:model-value="filter"
          @keydown.enter.prevent.stop="load()"
        />
        <Button
          type="button"
          size="sm"
          variant="outline"
          @click="load()"
        >
          {{ publicHost ? 'Search' : 'Refresh' }}
        </Button>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          @click="close"
        >
          Close
        </Button>
      </div>
      <p
        v-if="state.status === 'loading'"
        role="status"
      >
        Loading choices…
      </p>
      <template v-else-if="state.status === 'error'">
        <p role="alert">
          {{ state.message }}
        </p>
        <slot
          v-if="credential"
          name="credential-error"
        />
      </template>
      <template v-else-if="state.status === 'ready'">
        <p role="status">
          {{ state.page.choices.length }} choices on this page
          <span v-if="state.page.skipped"> · {{ state.page.skipped }} skipped</span>
          <span v-if="state.page.truncated"> · More matches. Narrow your search.</span>
        </p>
        <div class="grid max-h-52 overflow-auto">
          <button
            v-for="(choice, index) in state.page.choices"
            :key="index"
            type="button"
            class="rounded p-2 text-left break-all hover:bg-accent focus-visible:ring-2 focus-visible:ring-inset"
            @click="pick(choice)"
          >
            {{ choice.label }}
            <span
              v-if="choice.detail"
              class="text-muted-foreground"
            > · {{ choice.detail }}</span>
            <span
              v-if="choice.label !== choice.value && choice.detail !== choice.value"
              class="text-muted-foreground"
            > · {{ choice.value }}</span>
          </button>
        </div>
        <Button
          v-if="state.page.continuation"
          type="button"
          size="sm"
          variant="outline"
          @click="load(state.page.continuation)"
        >
          Next page
        </Button>
      </template>
    </template>
  </div>
</template>
