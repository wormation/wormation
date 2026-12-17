<script setup lang="ts">
import { ref, watch } from 'vue'
import { credentialClient, errorMessage, flowClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import type { ReviewPluginReplacementResponse } from '@/gen/wormation/v1/flow_pb'

const props = defineProps<{ flowId: string; nodeId: string; draftVersion: bigint; disabled: boolean }>()
const emit = defineEmits<{ saved: [] }>()
const preview = ref<ReviewPluginReplacementResponse>()
const choices = ref<{ id: string; name: string }[]>([])
const credentialId = ref('')
const busy = ref(false)
const error = ref('')
let generation = 0

function cancel() {
  generation++
  preview.value = undefined
  credentialId.value = ''
  choices.value = []
  error.value = ''
  busy.value = false
}
watch(() => [props.flowId, props.nodeId, props.draftVersion], cancel)

async function review(hash?: string) {
  if (busy.value || props.disabled) return
  const current = ++generation
  busy.value = true
  error.value = ''
  preview.value = undefined
  try {
    const result = await flowClient.reviewPluginReplacement({
      flowId: props.flowId, nodeId: props.nodeId, draftVersion: props.draftVersion,
      credentialId: credentialId.value, review: hash,
    })
    if (generation !== current) return
    if (hash) {
      cancel()
      emit('saved')
      return
    }
    if (!result.requiredType) {
      preview.value = result
      return
    }
    const { credentials } = await credentialClient.listCredentials({})
    if (generation !== current) return
    const alternative = result.source === 'integration.sheets' || result.source === 'integration.gmail'
    choices.value = credentials.filter(c => result.requiredType.startsWith('plugin:')
      ? c.type === result.requiredType || c.linkedPluginTypes.includes(result.requiredType)
        || (alternative && c.id === result.previousCredential)
      : c.type === result.requiredType && c.id === result.previousCredential)
    preview.value = result
  } catch (cause) {
    if (generation === current) error.value = errorMessage(cause)
  } finally {
    if (generation === current) busy.value = false
  }
}
</script>

<template>
  <div class="space-y-2 text-xs">
    <Button
      v-if="!preview"
      variant="outline"
      size="sm"
      :disabled="disabled || busy"
      @click="review()"
    >
      Preview plugin replacement
    </Button>
    <p v-if="disabled">
      Save the draft and finish running it before replacing this node.
    </p>
    <p
      v-if="error"
      role="alert"
    >
      {{ error }}
    </p>
    <template v-if="preview">
      <p class="break-all">
        {{ preview.source }} v{{ preview.behaviorVersion }} → {{ preview.target }}
      </p>
      <p v-if="preview.source === 'integration.sheets' || preview.source === 'integration.gmail'">
        Confirm the original HTTP credential or choose a linked Google account. Check the account before publishing.
      </p>
      <p v-else-if="preview.requiredType.startsWith('plugin:')">
        Replace credential {{ preview.previousCredential }}. Keep all other fields and connections.
      </p>
      <p v-else-if="preview.requiredType">
        Confirm the existing HTTP credential. Keep all fields and connections.
      </p>
      <p v-else>
        Keep this public read anonymous. Keep all fields and connections.
      </p>
      <p
        v-for="note in preview.notes"
        :key="note"
      >
        {{ note }}
      </p>
      <select
        v-if="preview.requiredType"
        v-model="credentialId"
        class="w-full rounded border p-1"
        aria-label="Plugin credential"
        :disabled="disabled"
        @change="review()"
      >
        <option value="">
          Select a plugin credential
        </option>
        <option
          v-for="c in choices"
          :key="c.id"
          :value="c.id"
        >
          {{ c.name }}
        </option>
      </select>
      <p
        v-for="message in preview.blockers"
        :key="message"
      >
        {{ message }}
      </p>
      <Button
        v-if="preview.review"
        size="sm"
        :disabled="disabled || credentialId !== preview.credential"
        @click="review(preview.review)"
      >
        Replace in draft
      </Button>
      <Button
        variant="ghost"
        size="sm"
        @click="cancel"
      >
        Cancel
      </Button>
    </template>
  </div>
</template>
