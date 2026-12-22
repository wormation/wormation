<script setup lang="ts">
import { onScopeDispose, ref, shallowRef, watch } from 'vue'

import { credentialClient, errorMessage } from '@/api/client'
import type { Choice } from '../schema'
import SearchableSelect from './SearchableSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { ModelListPurpose } from '@/gen/wormation/v1/credential_pb'

const props = defineProps<{
  inputId: string
  credential?: string
  purpose: ModelListPurpose.CHAT | ModelListPurpose.EMBEDDING | ModelListPurpose.DECISION
  readonly?: boolean
  placeholder?: string
}>()
const model = defineModel<string>()
const models = shallowRef<Choice[]>([])
const loading = ref(false)
const message = ref('')
let request: AbortController | undefined

watch([() => props.credential, () => props.purpose], () => {
  request?.abort()
  models.value = []
  loading.value = false
  message.value = ''
})

onScopeDispose(() => request?.abort())

async function load() {
  const id = props.credential
  if (!id || loading.value) return
  request = new AbortController()
  const { signal } = request
  const options = { signal, timeoutMs: 20000 }
  loading.value = true
  message.value = ''
  models.value = []
  try {
    const { jobId } = await credentialClient.beginModelList({ id, purpose: props.purpose }, options)
    if (signal.aborted) return
    for await (const { job } of credentialClient.watchCredentialJob({ jobId }, options)) {
      if (signal.aborted) return
      if (job?.status === 'failed') throw new Error(job.error || 'Could not load models')
      if (job?.status === 'succeeded') {
        const ids = [...new Set(job.models)]
        const routes = ids.filter(id => id.startsWith('dynamic/')).sort()
        const others = ids.filter(id => !id.startsWith('dynamic/')).sort()
        models.value = [...routes, ...others].map(value => ({ value, label: value }))
        if (!models.value.length) message.value = 'The provider returned no models.'
        else if (props.purpose === ModelListPurpose.DECISION) message.value = 'Custom OpenAI-compatible endpoints return an unfiltered list. Choose a decision model.'
        return
      }
    }
  } catch (failure) {
    if (!signal.aborted) message.value = errorMessage(failure)
  } finally {
    if (!signal.aborted) loading.value = false
  }
}
</script>

<template>
  <div class="flex items-center gap-2">
    <Input
      :id="inputId"
      :model-value="model ?? ''"
      :disabled="readonly"
      :placeholder="placeholder ?? (purpose === ModelListPurpose.DECISION ? 'Enter a decision model ID' : 'Use credential default')"
      class="h-8"
      @update:model-value="model = String($event)"
    />
    <Button
      v-if="!readonly"
      type="button"
      variant="outline"
      size="sm"
      :disabled="!credential || loading"
      @click="load"
    >
      {{ loading ? 'Loading…' : 'Find models' }}
    </Button>
  </div>
  <SearchableSelect
    v-if="models.length"
    :id="`${inputId}-choices`"
    v-slot="{ value }"
    v-model="model"
    label="Available models"
    :options="models"
    :disabled="readonly"
    virtual
    placeholder="Choose an available model"
  >
    <span class="truncate">
      <span
        v-if="value.includes('/')"
        class="font-medium"
        :class="value.startsWith('dynamic/') ? 'text-primary-text' : 'text-muted-foreground'"
      >{{ value.slice(0, value.indexOf('/') + 1) }}</span>{{ value.slice(value.indexOf('/') + 1) }}
    </span>
  </SearchableSelect>
  <p
    v-if="message"
    class="text-xs text-muted-foreground"
  >
    {{ message }}
  </p>
</template>
