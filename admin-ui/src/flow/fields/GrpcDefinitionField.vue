<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, useTemplateRef, watch } from 'vue'

import { errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import type { GrpcDefinition } from '@/gen/wormation/v1/credential_pb'
import { formatMessage, inspect, isBlankObject, reflectDefinition, uploadDefinition } from './grpc'
import SearchableSelect from './SearchableSelect.vue'

const props = defineProps<{
  inputId: string
  endpoint: string
  credential?: string
  schema: string
  method: string
  message: unknown
  readonly?: boolean
}>()
const emit = defineEmits<{ change: [patch: { schema: string; method: string; message?: string }] }>()
const loaded = shallowRef<GrpcDefinition>()
const busy = ref(false)
const error = ref('')
const picker = useTemplateRef<HTMLInputElement>('picker')
const unary = computed(() => loaded.value?.methods.filter(method => !method.streaming) ?? [])
const streaming = computed(() => loaded.value?.methods.filter(method => method.streaming) ?? [])
const missing = computed(() => !!props.method && !!loaded.value && !unary.value.some(method => method.name === props.method))
let request: AbortController | undefined

onBeforeUnmount(() => request?.abort())
// A definition belongs to its server. A late answer must not fill in another one.
watch(() => [props.endpoint, props.credential], () => { request?.abort(); busy.value = false; error.value = '' })

async function run(load: (signal: AbortSignal) => Promise<void>) {
  request?.abort()
  const current = request = new AbortController()
  busy.value = true
  error.value = ''
  try {
    await load(current.signal)
  } catch (failure) {
    if (!current.signal.aborted) error.value = errorMessage(failure)
  } finally {
    if (request === current) busy.value = false
  }
}

async function use(definition: GrpcDefinition, signal: AbortSignal) {
  if (signal.aborted) return
  loaded.value = definition
  const [only, second] = unary.value
  const name = unary.value.some(method => method.name === props.method) ? props.method : second ? undefined : only?.name
  if (name) await store(name, signal)
}

async function store(method: string, signal: AbortSignal) {
  if (!loaded.value) return
  const chosen = await inspect({ descriptor: loaded.value.descriptor, method }, signal)
  const { message } = props
  emit('change', {
    schema: chosen.descriptor,
    method,
    ...(isBlankObject(message) && chosen.messageJson && { message: formatMessage(chosen.messageJson) }),
  })
}

const reflect = () => run(async signal => use(await reflectDefinition(props.endpoint.trim(), props.credential, signal), signal))
const reopen = () => run(async (signal) => { loaded.value = await inspect({ descriptor: props.schema }, signal) })

function upload(event: Event) {
  if (!(event.target instanceof HTMLInputElement)) return
  const files = [...event.target.files ?? []]
  event.target.value = ''
  if (files.length) void run(async signal => use(await uploadDefinition(files, signal), signal))
}

function choose(name?: string) {
  if (name && name !== props.method) void run(signal => store(name, signal))
}
</script>

<template>
  <div class="grid min-w-0 gap-2 text-sm">
    <strong
      :id="unary.length ? undefined : inputId"
      class="min-w-0 wrap-anywhere"
    >{{ method || 'No method selected' }}</strong>
    <div
      v-if="!readonly"
      class="flex flex-wrap gap-2"
    >
      <Button
        type="button"
        variant="outline"
        size="sm"
        :disabled="!endpoint.trim() || busy"
        @click="reflect"
      >
        {{ busy ? 'Loading…' : 'Load from server' }}
      </Button>
      <Button
        type="button"
        variant="outline"
        size="sm"
        :disabled="busy"
        @click="picker?.click()"
      >
        Upload .proto files
      </Button>
      <Button
        v-if="schema && !loaded"
        type="button"
        variant="outline"
        size="sm"
        :disabled="busy"
        @click="reopen"
      >
        Change method
      </Button>
      <input
        ref="picker"
        type="file"
        multiple
        accept=".proto"
        class="hidden"
        aria-label="Service definition files"
        @change="upload"
      >
    </div>
    <SearchableSelect
      v-if="unary.length && !readonly"
      :id="inputId"
      label="Method"
      placeholder="Choose a method"
      :model-value="missing ? undefined : method"
      :options="unary.map(({ name }) => ({ value: name, label: name }))"
      @update:model-value="choose"
    />
    <p
      v-if="missing"
      role="status"
      class="text-xs text-destructive"
    >
      The loaded definition does not contain {{ method }}. The node keeps its saved definition until you choose a method.
    </p>
    <p
      v-if="loaded && !unary.length"
      role="status"
      class="text-xs text-muted-foreground"
    >
      The definition contains no unary methods.
    </p>
    <details
      v-if="streaming.length"
      class="min-w-0 text-xs text-muted-foreground"
    >
      <summary>Streaming methods are not available ({{ streaming.length }})</summary>
      <ul class="wrap-anywhere">
        <li
          v-for="entry in streaming"
          :key="entry.name"
        >
          {{ entry.name }}
        </li>
      </ul>
    </details>
    <p
      v-if="schema"
      class="text-xs text-muted-foreground"
    >
      The definition is saved in this node. Running the flow does not load it again.
    </p>
    <p
      v-if="error"
      role="alert"
      class="text-xs whitespace-pre-wrap text-destructive wrap-anywhere"
    >
      {{ error }}
    </p>
  </div>
</template>
