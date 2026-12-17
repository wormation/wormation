<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { computed, onMounted, onScopeDispose, ref } from 'vue'
import { toast } from 'vue-sonner'

import { assistantClient, errorMessage } from '@/api/client'
import { useAppAssistant } from '@/composables/useAppAssistant'
import CredentialPicker from '@/components/CredentialPicker.vue'
import { Button } from '@/components/ui/button'
import { Label } from '@/components/ui/label'
import { Switch } from '@/components/ui/switch'
import AiModelField from '@/flow/fields/AiModelField.vue'
import { AssistantSettingsSchema } from '@/gen/wormation/v1/assistant_pb'
import { ModelListPurpose } from '@/gen/wormation/v1/credential_pb'

const lifetime = new AbortController()
const { signal } = lifetime
const settings = ref(create(AssistantSettingsSchema))
const assistant = useAppAssistant()
const credentialTypes = ref<string[]>([])
const loading = ref(true)
const saving = ref(false)
const loadError = ref('')
const saveError = ref('')
const credential = computed({
  get: () => settings.value.credentialId || undefined,
  set: (id: string | undefined) => {
    settings.value.credentialId = id ?? ''
    settings.value.model = ''
  },
})
const canSave = computed(() => !saving.value && (!settings.value.enabled
  || (!!settings.value.credentialId && !!settings.value.model.trim())))

async function load() {
  loading.value = true
  loadError.value = ''
  try {
    const response = await assistantClient.getAssistantSettings({}, { signal })
    if (signal.aborted) return
    settings.value = response.settings ?? create(AssistantSettingsSchema)
    credentialTypes.value = response.credentialTypes
  } catch (error) {
    if (!signal.aborted) loadError.value = errorMessage(error)
  } finally {
    loading.value = false
  }
}

async function save() {
  if (!canSave.value) return
  saving.value = true
  saveError.value = ''
  try {
    const response = await assistantClient.saveAssistantSettings({ settings: settings.value }, { signal })
    if (signal.aborted) return
    if (response.settings) settings.value = response.settings
    assistant.refresh()
    toast.success('Flow assistant settings saved')
  } catch (error) {
    if (!signal.aborted) saveError.value = errorMessage(error)
  } finally {
    saving.value = false
  }
}

onMounted(load)
onScopeDispose(() => lifetime.abort())
</script>

<template>
  <section class="mx-auto max-w-5xl space-y-6 p-5">
    <header>
      <h1 class="text-2xl font-semibold">
        Flow assistant
      </h1>
      <p class="mt-1 text-sm text-muted-foreground">
        Choose whether editors in this tenant can use the Flow assistant and which AI model it calls.
      </p>
    </header>
    <p
      v-if="loading"
      class="text-sm text-muted-foreground"
      role="status"
    >
      Loading Flow assistant settings…
    </p>
    <div
      v-else-if="loadError"
      class="space-y-3"
    >
      <p
        class="text-sm text-destructive"
        role="alert"
      >
        Could not load Flow assistant settings. {{ loadError }}
      </p>
      <Button
        variant="outline"
        size="sm"
        @click="load"
      >
        Retry
      </Button>
    </div>
    <form
      v-else
      class="max-w-xl space-y-5 text-sm"
      @submit.prevent="save"
    >
      <div class="flex items-start gap-3 border-b pb-5">
        <Switch
          id="assistant-enabled"
          v-model="settings.enabled"
          aria-describedby="assistant-enabled-hint"
          :disabled="saving"
        />
        <div class="space-y-1">
          <Label for="assistant-enabled">Enable Flow assistant</Label>
          <p
            id="assistant-enabled-hint"
            class="text-muted-foreground"
          >
            Turning it off keeps your settings and stops new assistant requests.
          </p>
        </div>
      </div>
      <div class="space-y-2">
        <Label for="assistant-credential">AI provider credential</Label>
        <CredentialPicker
          v-model="credential"
          input-id="assistant-credential"
          :types="credentialTypes"
          :disabled="saving"
        />
      </div>
      <div class="space-y-2">
        <Label for="assistant-model">Default model</Label>
        <AiModelField
          :model-value="settings.model"
          input-id="assistant-model"
          :credential="credential"
          :purpose="ModelListPurpose.CHAT"
          :readonly="saving"
          placeholder="Enter a model ID"
          @update:model-value="settings.model = $event ?? ''"
        />
        <p class="text-muted-foreground">
          Use Find models or enter an exact model ID. A provider and model are required to enable the assistant.
        </p>
      </div>
      <div class="flex items-start gap-3 border-t pt-5">
        <Switch
          id="assistant-run-data"
          v-model="settings.includeRunData"
          aria-describedby="assistant-run-data-hint"
          :disabled="saving"
        />
        <div class="space-y-1">
          <Label for="assistant-run-data">Share a run input sample</Label>
          <p
            id="assistant-run-data-hint"
            class="text-muted-foreground"
          >
            Allow the model to receive a small input sample from the selected node when explaining a run.
          </p>
        </div>
      </div>
      <p
        v-if="saveError"
        class="text-destructive"
        role="alert"
      >
        {{ saveError }}
      </p>
      <Button
        type="submit"
        :disabled="!canSave"
      >
        {{ saving ? 'Saving…' : 'Save settings' }}
      </Button>
    </form>
  </section>
</template>
