<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { errorMessage, pluginClient } from '@/api/client'
import type { LookupPluginChoicesResponse } from '@/gen/wormation/v1/plugin_pb'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { parameterExpression, type Config, type Field } from '../schema'

const props = defineProps<{
  flowId: string
  kind: string
  field: Field
  config: Config
  parentVisible: boolean
  revision: number
}>()
const emit = defineEmits<{ pick: [value: string] }>()
type State = { status: 'closed' | 'loading' }
  | { status: 'error'; message: string }
  | { status: 'ready'; page: LookupPluginChoicesResponse }
const state = ref<State>({ status: 'closed' })
const review = ref(false)
const search = ref('')
const credential = computed(() => typeof props.config.credential === 'string' ? props.config.credential : '')
const parent = computed(() => {
  const key = props.field.lookupParent
  if (!props.parentVisible || !key || parameterExpression(props.config, key) !== undefined) return ''
  const value = props.config[key]
  return typeof value === 'string' && !value.includes('{{') ? value : ''
})
const reason = computed(() => {
  if (!props.flowId) return 'Save this flow before looking up values.'
  if (!credential.value) return 'Select a saved connection or enter a value manually.'
  if (!props.parentVisible) return 'The parent field is hidden. Enter a value manually or change the input mode.'
  if (props.field.lookupParent && !parent.value) return `Enter a literal ${props.field.lookupParent} to look up choices.`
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
watch([credential, parent, reason, () => props.revision, () => props.flowId, () => props.kind], () => {
  close()
  review.value = !!props.config[props.field.name]
}, { flush: 'sync' })
watch(() => props.config[props.field.name], () => { review.value = false })

async function load(continuation = '') {
  cancel()
  if (reason.value) return
  const request = new AbortController()
  controller = request
  state.value = { status: 'loading' }
  try {
    const page = await pluginClient.lookupPluginChoices({
      flowId: props.flowId, kind: props.kind, field: props.field.name, credentialId: credential.value,
      parents: props.field.lookupParent ? { [props.field.lookupParent]: parent.value } : {},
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
  state.value = { status: 'loading' }
  timer = setTimeout(() => { void load() }, 350)
}
function pick(value: string) {
  close()
  review.value = false
  emit('pick', value)
}
</script>

<template>
  <div
    class="grid gap-1 text-xs"
    @keydown.esc.stop="close"
  >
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
        />
        <Button
          type="button"
          size="sm"
          variant="outline"
          @click="load()"
        >
          Refresh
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
      <p
        v-else-if="state.status === 'error'"
        role="alert"
      >
        {{ state.message }}
      </p>
      <template v-else-if="state.status === 'ready'">
        <p role="status">
          {{ state.page.choices.length }} choices on this page
        </p>
        <div class="grid max-h-52 overflow-auto">
          <button
            v-for="(choice, index) in state.page.choices"
            :key="index"
            type="button"
            class="rounded p-2 text-left break-all hover:bg-accent focus-visible:ring-2 focus-visible:ring-inset"
            @click="pick(choice.value)"
          >
            {{ choice.label }}
            <span
              v-if="choice.label !== choice.value"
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
