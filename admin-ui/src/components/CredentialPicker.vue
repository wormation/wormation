<script setup lang="ts">
import { KeyRound, Pencil, Plus } from '@lucide/vue'
import { computed, onMounted, ref, watch, type AriaAttributes } from 'vue'

import { credentialClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { CredentialOAuthStatus, type Credential } from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'

import CredentialEditor from './CredentialEditor.vue'
import SimpleSelect from './SimpleSelect.vue'

const props = defineProps<{
  inputId: string
  types: readonly string[]
  nodeType?: string
  disabled?: boolean
  anonymous?: boolean
  emptyLabel?: string
  baseUrl?: string
  fixedBaseUrl?: string
  control?: AriaAttributes
  needsApproval?: boolean
}>()
const emit = defineEmits<{
  picked: [credential: Credential | undefined]
  edited: [credential: Credential]
  resolved: [credential: Credential | undefined]
}>()
const model = defineModel<string>()
const auth = useAuthStore()
const credentials = ref<Credential[]>([])
const error = ref('')
const open = ref(false)
const editing = ref<Credential>()
const loading = ref(true)
function restoreFocus(event: Event) {
  const picker = document.getElementById(props.inputId)
  if (!picker || open.value) return
  event.preventDefault()
  picker.focus()
}

const options = computed(() => {
  // Keep the trigger focusable when testing a node reopens the Parameters tab.
  if (loading.value) return [{ label: 'Loading credentials…', value: 'loading', disabled: true }]
  const items = credentials.value.filter(item => !props.needsApproval && (item.type.startsWith('plugin:')
    ? item.linkedPluginTypes.some(type => props.types.includes(type)) : props.types.includes(item.type))
    && (!props.fixedBaseUrl || item.publicMeta.baseUrl === props.fixedBaseUrl))
    .map(item => ({ label: item.name, value: item.id }))
  if (props.anonymous || props.emptyLabel) items.unshift({ label: props.emptyLabel ?? 'Anonymous', value: 'anonymous' })
  return items
})
const selected = computed(() => credentials.value.find((item) => item.id === model.value))
watch(selected, credential => emit('resolved', credential))
const missing = computed(() => !loading.value && !error.value && !!model.value && !options.value.some((item) => item.value === model.value))
const selection = computed(() => {
  if (loading.value) return 'loading'
  if (missing.value) return undefined
  return (props.anonymous || props.emptyLabel) && !model.value ? 'anonymous' : model.value
})
const accessHint = computed(() => {
  if (loading.value || error.value || props.disabled) return undefined
  if (props.needsApproval || !props.types.length) {
    return 'Ask an administrator to approve the destination and credential type under Plugins → Manage capabilities.'
  }
  if (!auth.administrator && !options.value.some(option => option.value !== 'anonymous')) {
    return props.types.some(type => type.startsWith('plugin:'))
      ? 'Ask an administrator to create a compatible credential or grant this version access to an existing account.'
      : 'Ask an administrator to create a compatible credential.'
  }
  return undefined
})
const describedBy = computed(() => [
  props.control?.['aria-describedby'],
  (error.value || missing.value) && `${props.inputId}-unavailable`,
  accessHint.value && `${props.inputId}-access`,
].filter(Boolean).join(' ') || undefined)
const oauthNotice = computed(() => {
  if (!selected.value) return undefined
  if (selected.value.oauthStatus === CredentialOAuthStatus.NOT_AUTHORIZED) {
    return {
      text: 'This OAuth credential is not connected yet.',
      action: 'Authorize',
      destructive: true,
    }
  }
  if (selected.value.oauthStatus === CredentialOAuthStatus.AUTHORIZED_NO_REFRESH) {
    return {
      text: 'This OAuth credential has no refresh token and may expire.',
      action: 'Reconnect',
      destructive: false,
    }
  }
  return undefined
})

onMounted(async () => {
  try {
    credentials.value = (await credentialClient.listCredentials({})).credentials
  } catch (err) {
    error.value = errorMessage(err)
  } finally {
    loading.value = false
  }
})

function openCreate() {
  editing.value = undefined
  open.value = true
}

function openEdit() {
  if (!selected.value) return
  editing.value = selected.value
  open.value = true
}

function onSaved(credential: Credential) {
  const index = credentials.value.findIndex((item) => item.id === credential.id)
  if (index >= 0) credentials.value[index] = credential
  else credentials.value.push(credential)
  if (!editing.value) pick(credential.id)
  else emit('edited', credential)
}

function pick(value?: string) {
  if (loading.value) return
  const id = (props.anonymous || props.emptyLabel) && value === 'anonymous' ? '' : value
  model.value = id
  emit('picked', credentials.value.find(item => item.id === id))
}
</script>

<template>
  <div class="flex items-center gap-2">
    <SimpleSelect
      :id="inputId"
      :aria-busy="loading || undefined"
      :aria-describedby="describedBy"
      :aria-required="control?.['aria-required']"
      :aria-invalid="missing || control?.['aria-invalid']"
      :model-value="selection"
      class="min-w-0 flex-1 [&_[data-slot=select-value]]:truncate"
      :options="options"
      :disabled="disabled"
      :placeholder="missing ? 'Unavailable credential' : 'Select credential…'"
      @update:model-value="pick"
    >
      <template #selected="{ option }">
        {{ option.label }}
      </template>
    </SimpleSelect>
    <Button
      v-if="auth.administrator && selected && !missing && !disabled"
      type="button"
      variant="outline"
      size="icon-sm"
      aria-label="Edit credential"
      :title="`Edit credential: ${selected.name}`"
      @click="openEdit"
    >
      <Pencil />
    </Button>
    <Button
      v-if="auth.administrator && !disabled && !needsApproval && types.length"
      type="button"
      variant="outline"
      size="icon-sm"
      aria-label="Create credential"
      title="Create credential"
      :disabled="loading"
      @click="openCreate"
    >
      <Plus />
    </Button>
  </div>
  <p
    v-if="error || missing"
    :id="`${inputId}-unavailable`"
    role="alert"
    class="text-xs text-destructive"
  >
    {{ error || 'The selected credential is no longer available.' }}
  </p>
  <div
    v-else-if="oauthNotice"
    class="mt-1 flex flex-wrap items-center justify-between gap-2 text-xs"
    :class="oauthNotice.destructive ? 'text-destructive' : 'text-muted-foreground'"
  >
    <span>{{ oauthNotice.text }}</span>
    <Button
      v-if="auth.administrator && !disabled"
      type="button"
      variant="outline"
      size="sm"
      class="h-6 px-2 text-xs"
      @click="openEdit"
    >
      <KeyRound aria-hidden="true" /> {{ oauthNotice.action }}
    </Button>
  </div>
  <p
    v-if="accessHint"
    :id="`${inputId}-access`"
    class="text-xs text-muted-foreground"
  >
    {{ accessHint }}
  </p>
  <CredentialEditor
    v-model:open="open"
    :credential="editing"
    :allowed-types="types"
    :node-type="nodeType"
    :initial-base-url="fixedBaseUrl || baseUrl"
    :lock-base-url="!!fixedBaseUrl"
    @close-auto-focus="restoreFocus"
    @saved="onSaved"
  />
</template>
